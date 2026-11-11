//! SVC bridge shared by guest execution paths.
//!
//! Registers carry the SVC ABI; memory stays in the shared guest map. No lock
//! words, handle lists, or thread-local buffers are copied into kernel shadows.

use kernel::{Registers, SvcHandled, SvcOwner, SvcStep};

use crate::active;
use crate::fault::BootFault;

pub(crate) fn execute(cpu: *mut cpu::Cpu, pc: u64, imm: u32) -> Result<(), BootFault> {
    if cpu.is_null() {
        return Err(BootFault::Native {
            detail: format!("null CPU in SVC {imm:#x} at {pc:#x}"),
        });
    }
    let (thread, workers) = active::with_rest(|rest| (rest.thread, rest.workers.clone()));
    let mut regs = Registers { x: [0; 31], pc };
    // SAFETY: the native callback exclusively owns this thread's register file.
    let cpu = unsafe { &mut *cpu };
    regs.x.copy_from_slice(&cpu.x[..31]);
    let args = [regs.x[0], regs.x[1], regs.x[2], regs.x[3]];
    let lr = regs.x[30];
    let step = loop {
        workers.checkpoint(cpu)?;
        let step = active::with_kernel(|kernel| {
            if kernel
                .thread(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })?
                .phase
                != kernel::Phase::Running
            {
                return Ok(None);
            }
            kernel
                .call_svc(thread, imm, &mut regs)
                .map(Some)
                .map_err(|detail| BootFault::Kernel { pc, detail })
        })?;
        if let Some(step) = step {
            break step;
        }
    };
    let handled = match step {
        SvcStep::Returned(handled) => handled,
        SvcStep::Parked => workers.wait_gate(cpu, &mut regs)?,
        SvcStep::Stopped(stop) => return Err(BootFault::Stopped { pc, stop }),
    };
    route(handled, imm, &mut regs, cpu.tpidrro, pc)?;
    if regs.x[0] == u64::from(kernel::KernelResult::BadHandle.code()) {
        eprintln!("host: SVC {imm:#x} at {pc:#x}, lr={lr:#x}, args={args:#x?}: BadHandle");
    }
    cpu.x[..31].copy_from_slice(&regs.x);
    // Admit a newly started child before this caller can park behind it.
    // Worker creation follows SVC completion, not every indirect guest call.
    if imm == 0x09 && regs.x[0] == 0 {
        workers.start_runnable()?;
    }
    workers.checkpoint(cpu)
}

/// Deferred SVCs returned by `Kernel::poll` use the same routing as immediate calls.
pub(crate) fn route(
    handled: SvcHandled,
    imm: u32,
    regs: &mut Registers,
    tls: u64,
    pc: u64,
) -> Result<(), BootFault> {
    if imm == 0x27 {
        use std::io::Write;
        let messages = active::with_kernel(|kernel| Ok(kernel.take_debug_text()))?;
        let mut out = std::io::stderr().lock();
        for message in messages {
            out.write_all(&message).map_err(|error| BootFault::Native {
                detail: format!("guest debug output: {error}"),
            })?;
        }
    }
    crate::ipc_svc::drain_closed()?;
    match handled {
        SvcHandled::Routed(SvcOwner::Memory) if imm == 0x06 => crate::query_svc::answer(regs),
        SvcHandled::Routed(SvcOwner::Memory) => crate::memory_svc::answer(regs, imm),
        SvcHandled::Routed(SvcOwner::Ipc) => crate::ipc_svc::answer(regs, tls, imm),
        SvcHandled::Routed(_) => Err(BootFault::UnsupportedSvc { pc, imm }),
        _ => Ok(()),
    }
}
