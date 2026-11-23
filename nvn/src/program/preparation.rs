//! Seal admitted source metadata independently of the guest owner. Compatible
//! sources remain unencoded until ordered issue chooses their physical group.
use super::{Compiled, Product, Program, RecordingMode, Source, shader_data};
use crate::{Device, Error, Preparation, Recording, footprint::Footprint, timestamp::Engine};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

mod owned;

// Shared admission for independent metadata and immutable upload jobs.
// Exhaustion retains the original deferred-inline path, never a false receipt.
const MAX_WORK_JOBS: usize = 2048;
pub use owned::PreparedMetadata;

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(super) struct Completion(Mutex<Progress>);

#[derive(Default)]
struct Progress {
    ready: Option<Result<Program, Error>>,
    waiting: bool,
    first_wait_ns: Option<u64>,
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
        progress.ready = Some(result);
        progress.waiting
    }
}

struct Job {
    retained: Weak<Compiled>,
    footprint: Footprint,
    clock: Option<Arc<Engine>>,
    revision: u64,
}

impl Job {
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
        let Product::Recording(result) = &retained.product else {
            unreachable!("only detached native recordings have encoding jobs");
        };
        result.publish(Arc::as_ptr(&retained) as usize, prepared)
    }
}

/// Bounded native preparation. Workers seal the original admitted sources;
/// only sources requiring standalone encoding are recorded here. Every accepted
/// list keeps its logical queue positions until ordered linking.
pub struct RecordingPool {
    send: Option<mpsc::Sender<Work>>,
    workers: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    credits: Arc<std::sync::atomic::AtomicUsize>,
}

enum Work {
    Program(Job),
    Data(shader_data::Job),
    Metadata(Box<dyn FnOnce() + Send>),
}

impl RecordingPool {
    pub fn start(notify: impl Fn() + Send + Sync + 'static) -> Result<Self, Error> {
        let count = thread::available_parallelism().map_or(1, usize::from);
        eprintln!("nvn: retained recording workers={count}");
        let (send, recv) = mpsc::channel::<Work>();
        let recv = Arc::new(Mutex::new(recv));
        let mut pool = Self {
            send: Some(send),
            workers: Vec::new(),
            stop: Default::default(),
            credits: Default::default(),
        };
        let notify: Notify = Arc::new(notify);
        for lane in 0..count {
            let recv = recv.clone();
            let stop = pool.stop.clone();
            let notify = notify.clone();
            pool.workers.push(
                thread::Builder::new()
                    .name(format!("nvn-record-{lane}"))
                    .spawn(move || {
                        loop {
                            let Ok(job) = recv.lock().unwrap().recv() else {
                                break;
                            };
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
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

    pub(crate) fn data(
        &self,
        span: crate::allocation::Span,
        produce: impl FnOnce(u64, &mut [u8]) -> Result<(), Error> + Send + 'static,
    ) -> Result<Option<Arc<shader_data::Receipt>>, Error> {
        let Ok(_) = self
            .credits
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_WORK_JOBS).then_some(count + 1)
            })
        else {
            shader_data::initialize(&span, produce)?;
            return Ok(None);
        };
        let (job, receipt) = shader_data::Job::new(span, produce, self.credits.clone());
        self.send
            .as_ref()
            .expect("live retained recording pool")
            .send(Work::Data(job))
            .map_err(|_| Error::Invalid("retained NVN stage worker has stopped"))?;
        Ok(Some(receipt))
    }
}

impl Drop for RecordingPool {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        drop(self.send.take());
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
        mut recording: Recording,
        pool: &RecordingPool,
    ) -> Result<Program, Error> {
        recording.validate(self.context(), &self.0.mappings)?;
        if !recording.pipelines_ready()? {
            return Err(Error::Invalid("recording has an unresolved pipeline"));
        }
        let ops = recording.native_commands() as u64;
        let (source, footprint, ctx, revision) = Source::detach(recording, self.window_extent());
        let program = Compiled::unencoded(
            source,
            ctx.clone(),
            revision,
            Product::Recording(Completion::default()),
        );
        pool.send
            .as_ref()
            .expect("live retained recording pool")
            .send(Work::Program(Job {
                retained: Arc::downgrade(&program.0),
                footprint,
                clock: self.0.clock.get().cloned(),
                revision,
            }))
            .map_err(|_| Error::Invalid("retained recording pool has stopped"))?;
        ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
        Ok(program)
    }
}

impl Program {
    /// A ready prefix consumes the sealed source result, not the preparation
    /// placeholder. Compatible sources still need ordered physical linking.
    /// Subscribe only at the first missing result, atomically with the poll.
    pub fn prepared(&self) -> Result<Option<Program>, Error> {
        let Product::Recording(completion) = &self.0.product else {
            if !self.0.uploads_ready()? {
                return Ok(None);
            }
            return Ok(Some(self.clone()));
        };
        let mut progress = completion.0.lock().unwrap();
        if let Some(result) = &progress.ready {
            return match result {
                Ok(program) if program.0.uploads_ready()? => Ok(Some(program.clone())),
                Ok(_) => Ok(None),
                Err(error) => Err(error.clone()),
            };
        }
        if !progress.waiting && platform::frame_trace::event_enabled("nvn_recording_ready") {
            progress.first_wait_ns = Some(platform::frame_trace::now_ns());
        }
        progress.waiting = true;
        Ok(None)
    }

    pub fn has_retained_preparation(&self) -> bool {
        matches!(self.0.product, Product::Recording(_)) || !self.0.source.uploads.is_empty()
    }
}
