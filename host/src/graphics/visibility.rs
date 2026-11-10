//! Drive canonical visibility without holding a guest core or frontend lock.
use super::{BootFault, active, fault};
use nvn::native::{CpuVisibilityAdmission, Runtime};

/// The caller retains its CPU reservation through this drive and the actual
/// memory operation. A physical GPU completion alone cannot admit that access.
pub(super) fn drive(
    cpu: &mut cpu::Cpu,
    mut admit: impl FnMut(&mut Runtime) -> Result<CpuVisibilityAdmission, BootFault>,
) -> Result<(), BootFault> {
    let graphics = active::with_rest(|rest| rest.graphics.clone());
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_notified(cpu, None, || {
        let admission = {
            let mut state = graphics
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
            admit(&mut state.runtime)?
        };
        match admission {
            CpuVisibilityAdmission::Ready => Ok(Some(())),
            // The existing producer/loan owner publishes progress and wakes us.
            // Pulsing here would turn contention into a self-waking spin loop.
            CpuVisibilityAdmission::Busy => Ok(None),
            CpuVisibilityAdmission::Work(work) => {
                // Acquire the loan only after core-away, so cancellation before
                // the first poll cannot strand a renderer or a publication.
                let completion = work.execute();
                let result = graphics
                    .lock()
                    .map_err(|_| BootFault::Poisoned { what: "graphics" })?
                    .runtime
                    .commit_visibility_work(completion)
                    .map_err(fault);
                workers.wake().notify();
                result?;
                // Recheck exact reserved coverage, not a producer's maximum
                // epoch: another dirty fragment may still need publication.
                Ok(None)
            }
        }
    })
}
