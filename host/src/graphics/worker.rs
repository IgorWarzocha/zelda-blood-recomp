//! Process-owned submission and completion. Neither worker has guest TLS.
use super::{State, fault};
use crate::fault::BootFault;
use crate::native_threads::Wake;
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
    wake: Arc<Wake>,
}
impl ReplayWorker {
    pub(crate) fn start(
        graphics: Arc<Mutex<State>>,
        failure: Arc<Mutex<Option<BootFault>>>,
        wake: Arc<Wake>,
    ) -> Result<Self, BootFault> {
        let stop = Arc::new(AtomicBool::new(false));
        let replay_done = Arc::new(AtomicBool::new(false));
        let completion_graphics = graphics.clone();
        let completion_failure = failure.clone();
        let completion_stop = stop.clone();
        let completion_done = replay_done.clone();
        let completion_wake = wake.clone();
        // Start completion first: a replay can wait on a CPU reservation whose
        // prerequisite is canonical publication of an earlier GPU submission.
        let completion_join = std::thread::Builder::new()
            .name("nvn-completion".into())
            .spawn(move || {
                let result = caught(|| {
                    completion_pump(&completion_graphics, &completion_done, &completion_wake)
                });
                if let Err(error) = result {
                    worker_failed(
                        &completion_graphics,
                        &completion_failure,
                        &completion_stop,
                        &completion_wake,
                        error,
                    );
                }
                // Replay may still own a renderer/packet. Do not retire its
                // physical resources or execute future jobs during teardown.
                while !completion_done.load(Ordering::Acquire) {
                    let observed = completion_wake.snapshot();
                    if !completion_done.load(Ordering::Acquire) {
                        completion_wake.wait(observed, None);
                    }
                }
                if let Err(error) = caught(|| shutdown(&completion_graphics, &completion_wake)) {
                    worker_failed(
                        &completion_graphics,
                        &completion_failure,
                        &completion_stop,
                        &completion_wake,
                        error,
                    );
                }
            })
            .map_err(fault)?;
        let stopped = stop.clone();
        let worker_failure = failure.clone();
        let worker_done = replay_done.clone();
        let replay_graphics = graphics.clone();
        let replay_wake = wake.clone();
        let join = std::thread::Builder::new()
            .name("nvn-replay".into())
            .spawn(move || {
                if let Err(error) = caught(|| pump(&replay_graphics, &stopped, &replay_wake)) {
                    worker_failed(
                        &replay_graphics,
                        &worker_failure,
                        &stopped,
                        &replay_wake,
                        error,
                    );
                }
                // Keep completion servicing prerequisites until replay has
                // returned its last real submitted owner, even after stop.
                worker_done.store(true, Ordering::Release);
                replay_wake.notify();
            });
        let join = match join {
            Ok(join) => join,
            Err(error) => {
                stop.store(true, Ordering::Release);
                replay_done.store(true, Ordering::Release);
                wake.notify();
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
            wake,
        })
    }
    pub(crate) fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.notify();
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

fn pump(graphics: &Mutex<State>, stop: &AtomicBool, wake: &Wake) -> Result<(), BootFault> {
    eprintln!(
        "nvn: independent replay/submission and physical completion workers active; frontend locks exclude GPU waits"
    );
    while !stop.load(Ordering::Acquire) {
        let observed = wake.snapshot();
        if stop.load(Ordering::Acquire) {
            break;
        }
        let work = {
            let mut graphics = graphics
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
            graphics.runtime.take_replay_work().map_err(fault)?
        };
        let mut next = work;
        let mut progress = false;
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
            // Even a suspended logical job can publish a physical prefix.
            wake.notify();
            let (committed_progress, continuation) = result?;
            progress |= committed_progress;
            next = continuation;
        }
        if progress {
            std::thread::yield_now();
        } else {
            // Native CPU stores to guest event words have no host notifier.
            // Keep only that bounded fallback; queue/ownership changes wake now.
            wake.wait(observed, Some(std::time::Duration::from_millis(1)));
        }
    }
    Ok(())
}

fn completion_pump(
    graphics: &Mutex<State>,
    replay_done: &AtomicBool,
    wake: &Wake,
) -> Result<(), BootFault> {
    while !replay_done.load(Ordering::Acquire) {
        let observed = wake.snapshot();
        if replay_done.load(Ordering::Acquire) {
            break;
        }
        // Only this independent worker waits for hardware. It holds neither
        // State nor the replay renderer while satisfying the captured prefix.
        if complete(graphics, wake)? {
            std::thread::yield_now();
        } else {
            wake.wait(observed, None);
        }
    }
    Ok(())
}

fn shutdown(graphics: &Mutex<State>, wake: &Wake) -> Result<(), BootFault> {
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
        if !complete(graphics, wake)? {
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

fn complete(graphics: &Mutex<State>, wake: &Wake) -> Result<bool, BootFault> {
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
    wake.notify();
    result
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
    wake: &Wake,
    error: BootFault,
) {
    retain_failure(failure, error);
    stop.store(true, Ordering::Release);
    // Even a poisoned frontend must wake reservations. Recovery here is only
    // for sticky failure publication, never for normal replay or admission.
    let mut graphics = graphics.lock().unwrap_or_else(|poison| poison.into_inner());
    graphics.runtime.fault_replay();
    drop(graphics);
    wake.notify_stop();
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
