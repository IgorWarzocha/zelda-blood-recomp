//! Bounded native-source lowering; parsing/group ownership stays on the caller.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Error, Progress};

pub(super) struct Job {
    pub label: String,
    pub stage: crate::Stage,
    pub control: Vec<u8>,
    pub code: Vec<u8>,
    pub task: Option<(Vec<u8>, u64)>,
}

pub(super) struct Pool {
    jobs: Option<mpsc::SyncSender<Job>>,
    done: mpsc::Receiver<Result<crate::Stage, Error>>,
    workers: Vec<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    pending: usize,
}

impl Pool {
    pub fn new(root: &std::path::Path) -> Self {
        let limit = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(6);
        let (jobs, receiver) = mpsc::sync_channel::<Job>(limit * 2);
        let (sender, done) = mpsc::channel();
        let receiver = Arc::new(Mutex::new(receiver));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::new();
        for index in 0..limit {
            let receiver = Arc::clone(&receiver);
            let sender = sender.clone();
            let cancel = Arc::clone(&cancel);
            let root = root.to_owned();
            match std::thread::Builder::new()
                .name(format!("shader-native-{index}"))
                .spawn(move || {
                    let mut cache = crate::ampere::Cache::default();
                    cache.set_directory(&root);
                    while !cancel.load(Ordering::Acquire) {
                        let job = receiver.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok(job) = job else {
                            break;
                        };
                        if cancel.load(Ordering::Acquire) {
                            break;
                        }
                        let result = cache
                            .lower(
                                &job.control,
                                &job.code,
                                job.task
                                    .as_ref()
                                    .map(|(control, id)| (control.as_slice(), *id)),
                            )
                            .map_err(|e| {
                                Error(format!(
                                    "{}: static {:?} lowering: {e:?}",
                                    job.label, job.stage
                                ))
                            })
                            .and_then(|_| {
                                if cache.persistence_failed() {
                                    Err(Error(format!(
                                        "{}: native source persistence failed",
                                        job.label
                                    )))
                                } else {
                                    Ok(job.stage)
                                }
                            });
                        let failed = result.is_err();
                        if sender.send(result).is_err() {
                            break;
                        }
                        if failed {
                            cancel.store(true, Ordering::Release);
                            break;
                        }
                    }
                }) {
                Ok(worker) => workers.push(worker),
                Err(e) => {
                    eprintln!(
                        "shader: native worker creation failed actual={} requested={limit}: {e}",
                        workers.len()
                    );
                    break;
                }
            }
        }
        drop(sender);
        eprintln!(
            "shader: archive native source workers={} queue_limit={}",
            workers.len(),
            limit * 2
        );
        Self {
            jobs: Some(jobs),
            done,
            workers,
            cancel,
            pending: 0,
        }
    }

    fn completed(
        &mut self,
        event: Result<crate::Stage, Error>,
        progress: &mut Progress,
    ) -> Result<(), Error> {
        self.pending -= 1;
        let stage = event?;
        progress.unique_stages += 1;
        if stage == crate::Stage::Compute {
            progress.compute_stages += 1;
        } else {
            progress.graphics_stages += 1;
        }
        Ok(())
    }

    pub fn poll(&mut self, progress: &mut Progress) -> Result<(), Error> {
        while let Ok(event) = self.done.try_recv() {
            self.completed(event, progress)?;
        }
        Ok(())
    }

    pub fn submit(
        &mut self,
        mut job: Job,
        progress: &mut Progress,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.workers.is_empty() {
            return Err(Error("no native source workers available".into()));
        }
        let mut tick = Instant::now();
        loop {
            self.poll(progress)?;
            if self.cancel.load(Ordering::Acquire) {
                return Err(Error("native source worker failed; NOT prepared".into()));
            }
            match self.jobs.as_ref().unwrap().try_send(job) {
                Ok(()) => {
                    self.pending += 1;
                    break;
                }
                Err(mpsc::TrySendError::Full(returned)) => job = returned,
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err(Error("native source worker queue disconnected".into()));
                }
            }
            match self.done.recv_timeout(Duration::from_millis(25)) {
                Ok(event) => self.completed(event, progress)?,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(_) => return Err(Error("native source workers terminated".into())),
            }
            if tick.elapsed() >= Duration::from_millis(100) {
                pulse()?;
                tick = Instant::now();
            }
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        progress: &mut Progress,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        drop(self.jobs.take());
        let mut tick = Instant::now();
        while self.pending != 0 {
            match self.done.recv_timeout(Duration::from_millis(25)) {
                Ok(event) => self.completed(event, progress)?,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(_) => {
                    return Err(Error(
                        "incomplete native source preparation; NOT prepared".into(),
                    ));
                }
            }
            if tick.elapsed() >= Duration::from_millis(100) {
                pulse()?;
                tick = Instant::now();
            }
        }
        for worker in self.workers.drain(..) {
            worker
                .join()
                .map_err(|_| Error("native source worker panicked".into()))?;
        }
        Ok(())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        drop(self.jobs.take());
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}
