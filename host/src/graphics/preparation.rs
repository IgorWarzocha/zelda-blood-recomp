//! Capture the submitting guest's bytes before resuming it, outside State.
use super::{BootFault, active, fault};

pub(super) fn drive(cpu: &mut cpu::Cpu, id: u64) -> Result<(), BootFault> {
    let graphics = active::with_rest(|rest| rest.graphics.clone());
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_notified(cpu, None, || {
        // Admission happens only after core-away. Cancellation before this poll
        // cannot strand an owned capture or leave frontend admission closed.
        let analysis = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
            .legacy()
            .take_preparation_analysis(id)
            .map_err(fault)?;
        let Some(analysis) = analysis else {
            return Ok(None);
        };
        let analyzed = analysis.execute();
        let work = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
            .legacy()
            .take_preparation_work(analyzed)
            .map_err(fault);
        let work = match work {
            Ok(work) => work,
            Err(error) => {
                workers.graphics_progress().capture_released();
                return Err(error);
            }
        };
        let completion = work.execute();
        let result = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
            .legacy()
            .commit_preparation_work(completion)
            .map_err(fault);
        workers.graphics_progress().capture_released();
        result.map(|()| Some(()))
    })
}
