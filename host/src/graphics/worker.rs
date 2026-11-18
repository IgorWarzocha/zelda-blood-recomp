//! Process-owned submission and completion. Neither worker has guest TLS.
use super::{Progress, State, fault};
use crate::fault::BootFault;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;

pub(crate) struct ReplayWorker {
    graphics: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    completion_join: Option<JoinHandle<()>>,
    failure: Arc<Mutex<Option<BootFault>>>,
    progress: Arc<Progress>,
}
impl ReplayWorker {
    pub(crate) fn start(
        graphics: Arc<Mutex<State>>,
        failure: Arc<Mutex<Option<BootFault>>>,
        progress: Arc<Progress>,
    ) -> Result<Self, BootFault> {
        let stop = Arc::new(AtomicBool::new(false));
        let replay_done = Arc::new(AtomicBool::new(false));
        let completion_graphics = graphics.clone();
        let completion_failure = failure.clone();
        let completion_stop = stop.clone();
        let completion_done = replay_done.clone();
        let completion_progress = progress.clone();
        // Start completion first: a replay can wait on a CPU reservation whose
        // prerequisite is canonical publication of an earlier GPU submission.
        let completion_join = std::thread::Builder::new()
            .name("nvn-completion".into())
            .spawn(move || {
                let result = caught(|| {
                    completion_pump(&completion_graphics, &completion_done, &completion_progress)
                });
                if let Err(error) = result {
                    worker_failed(
                        &completion_graphics,
                        &completion_failure,
                        &completion_stop,
                        &completion_progress,
                        error,
                    );
                }
                // Replay may still own a renderer/packet. Do not retire its
                // physical resources or execute future jobs during teardown.
                while !completion_done.load(Ordering::Acquire) {
                    let observed = completion_progress.completion.snapshot();
                    if !completion_done.load(Ordering::Acquire) {
                        completion_progress.completion.wait(observed, None);
                    }
                }
                if let Err(error) = caught(|| shutdown(&completion_graphics, &completion_progress))
                {
                    worker_failed(
                        &completion_graphics,
                        &completion_failure,
                        &completion_stop,
                        &completion_progress,
                        error,
                    );
                }
            })
            .map_err(fault)?;
        let stopped = stop.clone();
        let worker_failure = failure.clone();
        let worker_done = replay_done.clone();
        let replay_graphics = graphics.clone();
        let replay_progress = progress.clone();
        let join = std::thread::Builder::new()
            .name("nvn-replay".into())
            .spawn(move || {
                if let Err(error) = caught(|| pump(&replay_graphics, &stopped, &replay_progress)) {
                    worker_failed(
                        &replay_graphics,
                        &worker_failure,
                        &stopped,
                        &replay_progress,
                        error,
                    );
                }
                // Keep completion servicing prerequisites until replay has
                // returned its last real submitted owner, even after stop.
                worker_done.store(true, Ordering::Release);
                replay_progress.completion.notify();
            });
        let join = match join {
            Ok(join) => join,
            Err(error) => {
                stop.store(true, Ordering::Release);
                replay_done.store(true, Ordering::Release);
                progress.completion.notify();
                if let Err(panic) = completion_join.join() {
                    retain_failure(&failure, panic_fault(panic));
                }
                return Err(fault(error));
            }
        };
        Ok(Self {
            graphics,
            stop,
            join: Some(join),
            completion_join: Some(completion_join),
            failure,
            progress,
        })
    }
    pub(crate) fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.progress.replay.notify();
        if self.join.is_some() {
            // Guest workers are joined by our owner first. Release abandoned
            // preparation leases before waiting for replay: their prerequisites
            // can finish while the guest no longer exists to consume them.
            match self.graphics.lock() {
                Ok(mut graphics) => graphics.runtime.stop_replay(),
                Err(poison) => {
                    retain_failure(&self.failure, BootFault::Poisoned { what: "graphics" });
                    poison.into_inner().runtime.fault_replay();
                }
            }
        }
        if let Some(join) = self.join.take() {
            if let Err(panic) = join.join() {
                retain_failure(&self.failure, panic_fault(panic));
            }
        }
        if let Some(join) = self.completion_join.take() {
            if let Err(panic) = join.join() {
                retain_failure(&self.failure, panic_fault(panic));
            }
        }
        // Stop the event producer before the boot owner checks final delivery
        // failures. Joining it must hold neither graphics nor kernel locks.
        let vsync = match self.graphics.lock() {
            Ok(mut graphics) => graphics.vsync.take(),
            Err(poison) => {
                retain_failure(&self.failure, BootFault::Poisoned { what: "graphics" });
                poison.into_inner().vsync.take()
            }
        };
        drop(vsync);
    }
}
impl Drop for ReplayWorker {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn pump(graphics: &Mutex<State>, stop: &AtomicBool, progress: &Progress) -> Result<(), BootFault> {
    eprintln!(
        "nvn: independent replay/submission and physical completion workers active; frontend locks exclude GPU waits"
    );
    while !stop.load(Ordering::Acquire) {
        let observed = progress.replay.snapshot();
        if stop.load(Ordering::Acquire) {
            break;
        }
        let (work, unfinished_tickets) = {
            let mut graphics = graphics
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
            let work = graphics.runtime.take_replay_work().map_err(fault)?;
            (
                work,
                !graphics
                    .runtime
                    .order_done(graphics.runtime.issued_ticket()),
            )
        };
        let admitted = work.is_some();
        let mut next = work;
        while let Some(work) = next {
            // This returns submitted work, not fabricated GPU completion. No
            // frontend guard or guest TLS may cross the execution boundary.
            let completion = work.execute();
            let mut graphics = graphics
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
            // Publish every accepted prefix before continuing. Stop always
            // returns the renderer so shutdown can drain submitted owners.
            let result = graphics
                .runtime
                .commit_replay_work(completion, !stop.load(Ordering::Acquire))
                .map_err(fault);
            drop(graphics);
            // Even a suspended logical job can submit a physical prefix.
            let (_, continuation) = result?;
            progress.replay_committed(continuation.is_none());
            next = continuation;
        }
        if admitted {
            // A suspended head can expose other queues, so rescan once after
            // committing; publishing the prefix does not notify replay itself.
            std::thread::yield_now();
        } else {
            // Unfinished jobs can depend on raw guest stores and other
            // producers without a host notifier. An empty queue is instead
            // woken by the enqueue edge, including an ordered GPU wait.
            let timeout = unfinished_tickets.then(|| std::time::Duration::from_millis(1));
            progress.replay.wait(observed, timeout);
        }
    }
    Ok(())
}

fn completion_pump(
    graphics: &Mutex<State>,
    replay_done: &AtomicBool,
    progress: &Progress,
) -> Result<(), BootFault> {
    while !replay_done.load(Ordering::Acquire) {
        let observed = progress.completion.snapshot();
        if replay_done.load(Ordering::Acquire) {
            break;
        }
        // Only this independent worker waits for hardware. It holds neither
        // State nor the replay renderer while satisfying the captured prefix.
        if complete(graphics, progress)? {
            std::thread::yield_now();
        } else {
            progress.completion.wait(observed, None);
        }
    }
    Ok(())
}

fn shutdown(graphics: &Mutex<State>, progress: &Progress) -> Result<(), BootFault> {
    // No call to take_replay_work: queued logical jobs are cancelled, not run.
    loop {
        let pending = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
            .runtime
            .completion_pending();
        if !pending {
            break;
        }
        if !complete(graphics, progress)? {
            return Err(fault(
                "submitted GPU owners made no progress during shutdown drain",
            ));
        }
    }
    let work = graphics
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "graphics" })?
        .runtime
        .take_shutdown_work()
        .map_err(fault)?;
    if let Some(work) = work {
        let completion = work.execute();
        graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
            .runtime
            .commit_shutdown_work(completion)
            .map_err(fault)?;
    }
    graphics
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "graphics" })?
        .runtime
        .cancel_replay();
    Ok(())
}

fn complete(graphics: &Mutex<State>, progress: &Progress) -> Result<bool, BootFault> {
    let work = {
        let mut graphics = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
        graphics.runtime.take_completion_work(true).map_err(fault)?
    };
    let Some(work) = work else {
        return Ok(false);
    };
    let completion = work.execute();
    let mut graphics = graphics
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
    let result = graphics
        .runtime
        .commit_completion_work(completion)
        .map_err(fault);
    drop(graphics);
    if !result? {
        return Err(fault(
            "blocking GPU completion returned an unproven receipt",
        ));
    }
    progress.completion_committed();
    Ok(true)
}

fn retain_failure(failure: &Mutex<Option<BootFault>>, error: BootFault) {
    if let Ok(mut failure) = failure.lock() {
        if failure.is_none() {
            *failure = Some(error);
        }
    }
}

fn worker_failed(
    graphics: &Mutex<State>,
    failure: &Mutex<Option<BootFault>>,
    stop: &AtomicBool,
    progress: &Progress,
    error: BootFault,
) {
    retain_failure(failure, error);
    stop.store(true, Ordering::Release);
    // Even a poisoned frontend must wake reservations. Recovery here is only
    // for sticky failure publication, never for normal replay or admission.
    let mut graphics = graphics.lock().unwrap_or_else(|poison| poison.into_inner());
    graphics.runtime.fault_replay();
    drop(graphics);
    progress.replay.notify();
    progress.stop_guests();
}

fn caught(body: impl FnOnce() -> Result<(), BootFault>) -> Result<(), BootFault> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body))
        .unwrap_or_else(|panic| Err(panic_fault(panic)))
}

fn panic_fault(panic: Box<dyn std::any::Any + Send>) -> BootFault {
    let detail = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "non-string panic".into());
    fault(format!("NVN graphics worker panicked: {detail}"))
}
