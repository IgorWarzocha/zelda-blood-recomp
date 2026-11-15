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
    let (workers, thread) = active::with_rest(|rest| (rest.workers.clone(), rest.thread));
    let mut regs = Registers { x: [0; 31], pc };
    // SAFETY: the native callback exclusively owns this thread's register file.
    let cpu = unsafe { &mut *cpu };
    regs.x.copy_from_slice(&cpu.x[..31]);
    if imm == kernel::Svc::SleepThread as u32
        && crate::quiet_yield::is_yield(regs.x[0])
        && crate::quiet_yield::admit(thread)
    {
        crate::quiet_yield::barrier();
        return Ok(());
    }
    crate::quiet_yield::disarm();
    let args = [regs.x[0], regs.x[1], regs.x[2], regs.x[3]];
    let lr = regs.x[30];
    let (step, retained) = workers.call_svc(cpu, imm, &mut regs)?;
    let (handled, retained) = match step {
        SvcStep::Returned(handled) => (handled, retained),
        SvcStep::Parked => workers.wait_gate(cpu, &mut regs, imm)?,
        SvcStep::Stopped(stop) => return Err(BootFault::Stopped { pc, stop }),
    };
    // The ordinary return checkpoint shares its call/poll guard. Memory and
    // IPC still drive after their service, and lifecycle/debug work cannot
    // carry a retained-core observation across that host work.
    let routed = matches!(handled, SvcHandled::Routed(_));
    route(handled, imm, &mut regs, cpu.tpidrro, pc)?;
    let bad_handle = regs.x[0] == u64::from(kernel::KernelResult::BadHandle.code());
    if bad_handle {
        eprintln!("host: SVC {imm:#x} at {pc:#x}, lr={lr:#x}, args={args:#x?}: BadHandle");
    }
    cpu.x[..31].copy_from_slice(&regs.x);
    // Admit a newly started child before this caller can park behind it.
    // Worker creation follows SVC completion, not every indirect guest call.
    if imm == 0x09 && regs.x[0] == 0 {
        workers.start_runnable()?;
    }
    if routed {
        workers.checkpoint(cpu)?;
    } else if !retained || bad_handle {
        // Diagnostic output can block, just like explicit host routing.
        workers.retain_core(cpu)?;
    } else {
        // Preserve stop/failure observation after the body without repeating
        // the scheduler and event-drain transaction just completed above.
        workers.check_stop(cpu.pc)?;
    }
    crate::quiet_yield::commit(thread);
    if platform::frame_trace::event_enabled("guest_svc_continue")
        && matches!(imm, 0x0b | 0x11 | 0x18..=0x1d | 0x34 | 0x35 | 0x43 | 0x44)
    {
        platform::frame_trace::event(
            "guest_svc_continue",
            format_args!(
                "guest={} svc={imm} pc={pc} lr={lr} x0={} cpu_ns={:?}",
                thread.raw(),
                regs.x[0],
                platform::frame_trace::thread_cpu_ns()
            ),
        );
    }
    Ok(())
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
    // Only CloseHandle produces session/transfer close work here. IPC's own
    // dispatch paths drain their closes internally; queued producer closes
    // are event handles and never enter the IPC teardown queue.
    if imm == 0x16 {
        crate::ipc_svc::drain_closed()?;
    }
    match handled {
        SvcHandled::Routed(SvcOwner::Memory) if imm == 0x06 => crate::query_svc::answer(regs),
        SvcHandled::Routed(SvcOwner::Memory) => crate::memory_svc::answer(regs, imm),
        SvcHandled::Routed(SvcOwner::Ipc) => crate::ipc_svc::answer(regs, tls, imm),
        SvcHandled::Routed(_) => Err(BootFault::UnsupportedSvc { pc, imm }),
        _ => Ok(()),
    }
}
