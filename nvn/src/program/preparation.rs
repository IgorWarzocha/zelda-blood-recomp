//! Physical recording needs the sealed source and its owners, not a live
//! guest device, mapping catalogue, queue, or guest continuation.
use super::{Compiled, Product, Program};
use crate::{Device, Error, Recording, timestamp::Engine};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(super) struct Completion(Mutex<Progress>);

#[derive(Default)]
struct Progress {
    ready: Option<Result<Program, Error>>,
    waiting: bool,
}

impl Completion {
    fn publish(&self, result: Result<Program, Error>) -> bool {
        let mut progress = self.0.lock().unwrap();
        progress.ready = Some(result);
        progress.waiting
    }
}

struct Job {
    retained: Weak<Compiled>,
    clock: Option<Arc<Engine>>,
    revision: u64,
}

impl Job {
    fn run(self) -> bool {
        let Some(retained) = self.retained.upgrade() else {
            return false;
        };
        let encoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Compiled::build(
                &retained.ctx,
                retained.source.clone(),
                Vec::new(),
                Vec::new(),
                self.revision,
                self.clock.as_ref(),
            )
        }))
        .unwrap_or(Err(Error::Invalid(
            "retained NVN recording worker panicked",
        )));
        let Product::Recording(result) = &retained.product else {
            unreachable!("only detached native recordings have encoding jobs");
        };
        result.publish(encoded)
    }
}

/// Bounded parallel encoders. Only already sealed native sources cross this
/// boundary. Each accepted list still holds its own logical queue positions.
pub struct RecordingPool {
    send: Option<mpsc::Sender<Job>>,
    workers: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl RecordingPool {
    pub fn start(notify: impl Fn() + Send + Sync + 'static) -> Result<Self, Error> {
        let (send, recv) = mpsc::channel::<Job>();
        let recv = Arc::new(Mutex::new(recv));
        let mut pool = Self {
            send: Some(send),
            workers: Vec::new(),
            stop: Default::default(),
        };
        let notify: Notify = Arc::new(notify);
        let count = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4);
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
                            if job.run() {
                                notify();
                            }
                        }
                    })
                    .map_err(|e| Error::Resource(e.to_string()))?,
            );
        }
        Ok(pool)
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
    /// Retain the already validated guest operands. Physical recording may
    /// run independently; mapping invalidation is rechecked at actual issue.
    pub fn finish_retained(
        &self,
        mut recording: Recording,
        pool: &RecordingPool,
    ) -> Result<Program, Error> {
        recording.validate(self.context(), &self.maps)?;
        if !recording.pipelines_ready()? {
            return Err(Error::Invalid("recording has an unresolved pipeline"));
        }
        let ops = recording.native_commands() as u64;
        let (source, ctx, revision) = Compiled::seal(recording, self.window_trace.extent);
        let program = if source.late_launches.is_empty() {
            let program = Compiled::unencoded(
                source,
                ctx.clone(),
                revision,
                Product::Recording(Completion::default()),
            );
            pool.send
                .as_ref()
                .expect("live retained recording pool")
                .send(Job {
                    retained: Arc::downgrade(&program.0),
                    clock: self.timestamps.as_ref().map(|clock| clock.engine.clone()),
                    revision,
                })
                .map_err(|_| Error::Invalid("retained recording pool has stopped"))?;
            program
        } else {
            // Ordered material resolution still belongs to its issue position.
            Compiled::unencoded(
                source,
                ctx.clone(),
                revision,
                Product::Material(Box::default()),
            )
        };
        ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
        Ok(program)
    }
}

impl Program {
    /// A ready prefix consumes the physical result, not the logical placeholder.
    /// Subscribe only at the first missing result, atomically with the poll.
    pub fn prepared(&self) -> Result<Option<Program>, Error> {
        let Product::Recording(completion) = &self.0.product else {
            return Ok(Some(self.clone()));
        };
        let mut progress = completion.0.lock().unwrap();
        if let Some(result) = &progress.ready {
            return result.clone().map(Some);
        }
        progress.waiting = true;
        Ok(None)
    }

    pub fn has_retained_preparation(&self) -> bool {
        matches!(self.0.product, Product::Recording(_))
    }
}
