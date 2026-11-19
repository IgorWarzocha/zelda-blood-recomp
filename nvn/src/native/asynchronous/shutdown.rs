//! Final canonical drain of already executed GPU-only owners, never queued jobs.
use super::*;
use crate::native::DeviceSession;

#[must_use]
pub struct ShutdownWork {
    runtime: DeviceSession,
}
#[must_use]
pub struct ShutdownCompletion {
    work: ShutdownWork,
    result: Result<(), Error>,
}

impl ShutdownWork {
    pub fn execute(mut self) -> ShutdownCompletion {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.runtime.materialize_canonical_prefix(true)
        }))
        .unwrap_or_else(|_| {
            Err(Error::Unsupported(
                "GPU shutdown materialization panicked".into(),
            ))
        });
        ShutdownCompletion { work: self, result }
    }
}

impl Runtime {
    pub fn take_shutdown_work(&mut self) -> Result<Option<ShutdownWork>, Error> {
        if self.replay_in_flight() || self.completion_pending() {
            return Err(Error::Unsupported(
                "drain submitted replay before shutdown materialization".into(),
            ));
        }
        if self.renderer.is_none() {
            return Ok(None);
        }
        let mut runtime = self.worker(crate::native::Phase::Shutdown);

        runtime.renderer = self.renderer.take();
        Ok(Some(ShutdownWork { runtime }))
    }

    pub fn commit_shutdown_work(&mut self, completion: ShutdownCompletion) -> Result<(), Error> {
        self.renderer = completion.work.runtime.renderer;
        if let Err(error) = &completion.result {
            self.fault_replay_with(error);
        }
        completion.result
    }
}
