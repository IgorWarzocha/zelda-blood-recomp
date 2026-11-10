use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use cpu::Cpu;
use kernel::{GuestThread, Phase, Registers, Stop, SvcStep, ThreadId};

use super::{Workers, fault};
use crate::active::{self, Boot};
use crate::fault::BootFault;

/// Only scalar register seeds cross the OS-thread boundary, never a Cpu's live
/// guest-jump links or host thread pointer.
pub(super) struct Start {
    pub id: ThreadId,
    entry: u64,
    arg: u64,
    stack_top: u64,
    tls: u64,
    tlr: u64,
    handle: u32,
}

impl Start {
    pub fn from_thread(thread: &GuestThread) -> Self {
        Self {
            id: thread.id,
            entry: thread.entry,
            arg: thread.arg,
            stack_top: thread.stack_top,
            tls: thread.tls,
            tlr: thread.tlr,
            handle: thread.handle.raw(),
        }
    }

    fn cpu(&self) -> Cpu {
        let mut cpu = Cpu::new();
        cpu.pc = self.entry;
        cpu.sp = self.stack_top;
        cpu.tpidr = self.tls;
        cpu.tpidrro = self.tlr;
        cpu.excl_addr = u64::MAX;
        cpu.x[0] = self.arg;
        cpu.x[1] = u64::from(self.handle);
        cpu
    }
}

pub(super) fn run(workers: Arc<Workers>, mut boot: Boot, start: Start) {
    let failure = boot.rest.failure.clone();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _guard = active::install(&mut boot);
        let mut cpu = start.cpu();
        workers.checkpoint(&mut cpu)?;
        crate::native::call(&mut cpu, start.entry, &[start.arg, u64::from(start.handle)])?;
        // A naturally returning thread follows the same kernel exit path as
        // ExitThread. It must own a virtual core before issuing that SVC.
        let mut regs = Registers {
            x: [0; 31],
            pc: cpu.pc,
        };
        regs.x.copy_from_slice(&cpu.x[..31]);
        let step = loop {
            workers.checkpoint(&mut cpu)?;
            let step = active::with_kernel(|kernel| {
                // Admission and issuing the SVC must be atomic.
                if kernel
                    .thread(start.id)
                    .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })?
                    .phase
                    != Phase::Running
                {
                    return Ok(None);
                }
                kernel
                    .call_svc(start.id, 0x0a, &mut regs)
                    .map(Some)
                    .map_err(|detail| BootFault::Kernel { pc: cpu.pc, detail })
            })?;
            if let Some(step) = step {
                break step;
            }
        };
        match step {
            SvcStep::Stopped(Stop::Thread) => Ok(()),
            SvcStep::Stopped(stop) => Err(BootFault::Stopped { pc: cpu.pc, stop }),
            SvcStep::Parked => {
                workers.wait_gate(&mut cpu, &mut regs)?;
                Err(fault("ExitThread unexpectedly returned"))
            }
            SvcStep::Returned(_) => Err(fault("ExitThread unexpectedly returned")),
        }
    }))
    .unwrap_or_else(|_| Err(fault("guest worker panicked")));
    match result {
        Ok(())
        | Err(BootFault::Stopped {
            stop: Stop::Thread, ..
        }) => {}
        Err(error) => {
            // Shutdown-induced returns are not a new process fault. The first
            // real failure remains authoritative for every guest continuation.
            if !workers.stopping.load(Ordering::Acquire) {
                if let Ok(mut failure) = failure.lock() {
                    if failure.is_none() {
                        *failure = Some(error);
                    }
                }
                workers.shutdown();
            }
        }
    }
}
