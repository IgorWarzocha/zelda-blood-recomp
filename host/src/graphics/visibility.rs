//! Drive canonical visibility without holding a guest core or frontend lock.
use super::{BootFault, Progress, State, active, fault};
use nvn_old::native::{CpuVisibilityAdmission, Runtime, VisibilityCompletion};
use std::sync::Mutex;

pub(super) fn commit<T>(
    graphics: &Mutex<State>,
    progress: &Progress,
    completion: VisibilityCompletion,
    error: impl FnOnce(nvn_old::native::Error) -> BootFault,
    after: impl FnOnce(&mut State) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let mut state = graphics
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
    let result = state
        .runtime
        .commit_visibility_work(completion)
        .map_err(error)
        .and_then(|()| after(&mut state));
    let pending = state.runtime.completion_pending();
    drop(state);
    progress.visibility_committed(pending);
    result
}

/// The caller retains its CPU reservation through this drive and the actual
/// memory operation. A physical GPU completion alone cannot admit that access.
pub(super) fn drive(
    cpu: &mut cpu::Cpu,
    mut admit: impl FnMut(&mut Runtime) -> Result<CpuVisibilityAdmission, BootFault>,
) -> Result<(), BootFault> {
    let graphics = active::with_rest(|rest| rest.graphics.clone());
    let workers = active::with_rest(|rest| rest.workers.clone());
    let progress = workers.graphics_progress();
    workers.wait_host_on(cpu, &progress.visibility, None, || {
        let admission = {
            let mut state = graphics
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
            admit(&mut state.runtime)?
        };
        match admission {
            CpuVisibilityAdmission::Ready => Ok(Some(())),
            CpuVisibilityAdmission::Release(release) => {
                if let Err(error) = release.execute() {
                    let mut state = graphics
                        .lock()
                        .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
                    state.runtime.fault_visibility_release(error.clone());
                    let pending = state.runtime.completion_pending();
                    drop(state);
                    progress.visibility_committed(pending);
                    return Err(fault(error));
                }
                progress.visibility_committed(false);
                Ok(Some(()))
            }
            // The existing producer/loan owner publishes progress and wakes us.
            // Pulsing here would turn contention into a self-waking spin loop.
            CpuVisibilityAdmission::Busy => Ok(None),
            CpuVisibilityAdmission::Work(work) => {
                // Acquire the loan only after core-away, so cancellation before
                // the first poll cannot strand a renderer or a publication.
                let completion = work.execute();
                commit(&graphics, progress, completion, fault, |_| Ok(()))?;
                // Recheck exact reserved coverage, not a producer's maximum
                // epoch: another dirty fragment may still need publication.
                Ok(None)
            }
        }
    })
}
