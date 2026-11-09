//! SVC bridge shared by guest execution paths.
//!
//! Registers carry the SVC ABI; memory stays in the shared guest map. No lock
//! words, handle lists, or thread-local buffers are copied into kernel shadows.

use kernel::{Registers, SvcHandled, SvcOwner, SvcStep};

use crate::active;
use crate::fault::BootFault;

pub(crate) fn invoke(cpu: *mut cpu::Cpu, pc: u64, text: &str) -> Result<(), BootFault> {
    let text = text.split(',').next().ok_or(BootFault::Lift { pc })?;
    let text = text.trim().trim_end_matches("ull");
    let imm = if let Some(hex) = text.strip_prefix("0x") {
        u32::from_str_radix(hex, 16)
    } else {
        text.parse()
    }
    .map_err(|_| BootFault::Lift { pc })?;
    execute(cpu, pc, imm)
}

pub(crate) fn execute(cpu: *mut cpu::Cpu, pc: u64, imm: u32) -> Result<(), BootFault> {
    let (kernel, thread) = active::with_rest(|rest| (rest.kernel, rest.thread));
    if kernel.is_null() || cpu.is_null() {
        return Err(BootFault::Lift { pc });
    }
    let mut regs = Registers { x: [0; 31], pc };
    // SAFETY: the caller owns the CPU register file and the active boot kernel.
    // No address-space lock or kernel borrow survives the SVC call.
    let mut step = unsafe {
        regs.x.copy_from_slice(&(&(*cpu).x)[..31]);
        (*kernel).call_svc(thread, imm, &mut regs)
    }
    .map_err(|detail| BootFault::Kernel { pc, detail })?;
    // The native main call stack is its continuation. Keep it live while
    // workers run and time advances, rather than unwinding a blocked SVC.
    while matches!(step, SvcStep::Parked) && !crate::guest_run::flat() {
        crate::guest_run::slice()?;
        step = unsafe { (*kernel).poll(thread, &mut regs) }
            .map_err(|detail| BootFault::Kernel { pc, detail })?;
        if matches!(step, SvcStep::Parked) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    match step {
        SvcStep::Returned(handled) => {
            // SAFETY: `cpu` remains the caller's live register file.
            let tls = unsafe { (*cpu).tpidrro };
            route(handled, imm, &mut regs, tls, pc)?;
            unsafe { (&mut (*cpu).x)[..31].copy_from_slice(&regs.x) };
            if crate::guest_run::flat() {
                crate::guest_run::request_yield();
                Ok(())
            } else {
                crate::guest_run::slice()
            }
        }
        SvcStep::Parked => Err(BootFault::Parked { pc }),
        SvcStep::Stopped(stop) => Err(BootFault::Stopped { pc, stop }),
    }
}

/// Deferred SVCs returned by `Kernel::poll` use the same routing as immediate calls.
pub(crate) fn route(
    handled: SvcHandled,
    imm: u32,
    regs: &mut Registers,
    tls: u64,
    pc: u64,
) -> Result<(), BootFault> {
    crate::ipc_svc::drain_closed()?;
    match handled {
        SvcHandled::Routed(SvcOwner::Memory) if imm == 0x06 => crate::query_svc::answer(regs),
        SvcHandled::Routed(SvcOwner::Memory) => crate::memory_svc::answer(regs, imm),
        SvcHandled::Routed(SvcOwner::Ipc) => crate::ipc_svc::answer(regs, tls, imm),
        SvcHandled::Routed(_) => Err(BootFault::UnsupportedSvc { pc, imm }),
        _ => Ok(()),
    }
}
