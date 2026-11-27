//! Atomic native SVC admission, checkpoint and entry under one kernel guard.

use std::sync::Arc;

use cpu::Cpu;
use kernel::{Kernel, Phase, Registers, Stop, SvcHandled, SvcStep, ThreadId};

use super::{Workers, gate::ReturnWait};
use crate::{active, fault::BootFault};

enum Admission {
    NeedCore(Option<u64>),
    WaitForReturn(ReturnWait),
    Complete(SvcStep, bool),
}

impl Workers {
    pub(crate) fn call_svc(
        self: &Arc<Self>,
        cpu: &Cpu,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<(SvcStep, bool), BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let traced = matches!(imm, 0x0b | 0x11 | 0x18..=0x1d | 0x34 | 0x35 | 0x43 | 0x44)
            && platform::frame_trace::guest_event_enabled("guest_wait_svc", thread.raw());
        if traced {
            platform::frame_trace::guest_event(
                "guest_wait_svc",
                thread.raw(),
                format_args!(
                    "svc={imm} args={:?} pc={} lr={} cpu_ns={:?} handle_lists_not_read=true",
                    &regs.x[..4],
                    regs.pc,
                    regs.x[30],
                    platform::frame_trace::thread_cpu_ns()
                ),
            );
            if matches!(imm, 0x34 | 0x35) {
                super::guest_call(
                    cpu,
                    regs.pc,
                    "address_svc_call",
                    format_args!("svc={imm} address={}", regs.x[0]),
                );
            }
        }
        let pc = regs.pc;
        let wake = self.guest_wake(thread);
        loop {
            let observed = wake.snapshot();
            self.check_stop(cpu.pc)?;
            let admission = active::with_kernel(|kernel| {
                let failure = |detail| BootFault::Kernel { pc, detail };
                kernel.advance_to(self.now()).map_err(failure)?;
                if let Some(code) = kernel.process_exit_code() {
                    return Ok(Admission::Complete(
                        SvcStep::Stopped(Stop::Process(code)),
                        false,
                    ));
                }
                let Some(guest) = kernel.threads.get(thread) else {
                    return Ok(Admission::Complete(SvcStep::Stopped(Stop::Thread), false));
                };
                if guest.phase == Phase::Exited {
                    return Ok(Admission::Complete(SvcStep::Stopped(Stop::Thread), false));
                }
                if guest.phase != Phase::Running {
                    return Ok(Admission::NeedCore(kernel.next_wake_ns(thread)));
                }
                // call_svc checkpoints this live owner and retains a deferred
                // SVC if it must yield. No unlock/relock admission race or
                // separate full scheduler checkpoint is needed before entry.
                let step = kernel.call_svc(thread, imm, regs).map_err(failure)?;
                let (step, retained) = retain_return(kernel, thread, imm, pc, step)?;
                // Admit the wait under the same guard as the SVC. Queued event
                // delivery after this observation advances the saved Wake.
                if matches!(step, SvcStep::Parked)
                    && kernel.threads.get(thread).is_some_and(|t| {
                        matches!(t.phase, Phase::Sleeping | Phase::Blocked)
                            || (t.phase == Phase::CoreWait && t.current_core.is_none())
                    })
                {
                    let ticket = (!matches!(imm, 0x09 | 0x16 | 0x27))
                        .then(|| kernel.arm_native_return(thread))
                        .flatten();
                    return Ok(Admission::WaitForReturn(ReturnWait {
                        observed,
                        deadline: kernel.next_wake_ns(thread),
                        ticket,
                    }));
                }
                Ok(Admission::Complete(step, retained))
            })?;
            match admission {
                Admission::Complete(step, retained) => return Ok((step, retained)),
                Admission::WaitForReturn(wait) => {
                    let (handled, retained) =
                        self.resume_gate(cpu, regs, imm, Some((&wake, wait)))?;
                    return Ok((SvcStep::Returned(handled), retained));
                }
                Admission::NeedCore(deadline) => {
                    self.wait_progress(&wake, observed, deadline, None);
                }
            }
        }
    }
}

/// Complete an ordinary kernel return under the same guard that produced its
/// registers. Host services and lifecycle work still checkpoint after that work.
/// A false result retains the completed SVC while its caller reacquires a core;
/// it must never be interpreted as permission to execute the SVC again.
pub(super) fn retain_return(
    kernel: &mut Kernel,
    thread: ThreadId,
    imm: u32,
    pc: u64,
    step: SvcStep,
) -> Result<(SvcStep, bool), BootFault> {
    if !matches!(step, SvcStep::Returned(handled) if !matches!(handled, SvcHandled::Routed(_)))
        || matches!(imm, 0x09 | 0x16 | 0x27)
    {
        return Ok((step, false));
    }
    if let Some(code) = kernel.process_exit_code() {
        return Ok((SvcStep::Stopped(Stop::Process(code)), false));
    }
    if kernel
        .threads
        .get(thread)
        .is_none_or(|thread| thread.phase == Phase::Exited)
    {
        return Ok((SvcStep::Stopped(Stop::Thread), false));
    }
    let retained = kernel
        .native_checkpoint(thread)
        .map_err(|detail| BootFault::Kernel { pc, detail })?;
    Ok((step, retained))
}
