//! Atomic native SVC admission, checkpoint and entry under one kernel guard.

use std::sync::Arc;

use cpu::Cpu;
use kernel::{Phase, Registers, Stop, SvcStep};

use super::Workers;
use crate::{active, fault::BootFault};

impl Workers {
    pub(crate) fn call_svc(
        self: &Arc<Self>,
        cpu: &Cpu,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<SvcStep, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let pc = regs.pc;
        let wake = self.guest_wake(thread);
        loop {
            let observed = wake.snapshot();
            self.check_stop(cpu.pc)?;
            let (step, deadline) = active::with_kernel(|kernel| {
                let failure = |detail| BootFault::Kernel { pc, detail };
                kernel.advance_to(self.now()).map_err(failure)?;
                if let Some(code) = kernel.process_exit_code() {
                    return Ok((Some(SvcStep::Stopped(Stop::Process(code))), None));
                }
                let Some(guest) = kernel.threads.get(thread) else {
                    return Ok((Some(SvcStep::Stopped(Stop::Thread)), None));
                };
                if guest.phase == Phase::Exited {
                    return Ok((Some(SvcStep::Stopped(Stop::Thread)), None));
                }
                if guest.phase != Phase::Running {
                    return Ok((None, kernel.next_wake_ns(thread)));
                }
                // call_svc checkpoints this live owner and retains a deferred
                // SVC if it must yield. No unlock/relock admission race or
                // separate full scheduler checkpoint is needed before entry.
                kernel
                    .call_svc(thread, imm, regs)
                    .map(|step| (Some(step), None))
                    .map_err(failure)
            })?;
            if let Some(step) = step {
                return Ok(step);
            }
            self.wait_progress(&wake, observed, deadline, None, None);
        }
    }
}
