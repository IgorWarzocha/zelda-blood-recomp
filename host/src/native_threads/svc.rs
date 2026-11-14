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
        let traced = platform::frame_trace::active()
            && matches!(imm, 0x0b | 0x11 | 0x18..=0x1d | 0x34 | 0x35 | 0x43 | 0x44);
        if traced {
            platform::frame_trace::event(
                "guest_wait_svc",
                format_args!(
                    "guest={} svc={imm} args={:?} pc={} lr={} cpu_ns={:?} handle_lists_not_read=true",
                    thread.raw(),
                    &regs.x[..4],
                    regs.pc,
                    regs.x[30],
                    platform::frame_trace::thread_cpu_ns()
                ),
            );
        }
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
                let yielding = imm == kernel::Svc::SleepThread as u32
                    && crate::quiet_yield::is_yield(regs.x[0]);
                let step = kernel.call_svc(thread, imm, regs).map_err(failure)?;
                let kept = yielding
                    && matches!(step, SvcStep::Returned(_))
                    && kernel.yield_keeps(thread).map_err(failure)?;
                crate::quiet_yield::stage(kept);
                Ok((Some(step), None))
            })?;
            if let Some(step) = step {
                if traced {
                    platform::frame_trace::tail(
                        "guest_svc_result",
                        format_args!(
                            "guest={} svc={imm} step={step:?} x0={} pc={} lr={}",
                            thread.raw(),
                            regs.x[0],
                            regs.pc,
                            regs.x[30]
                        ),
                    );
                }
                return Ok(step);
            }
            crate::quiet_yield::disarm();
            self.wait_progress(&wake, observed, deadline, None, None);
        }
    }
}
