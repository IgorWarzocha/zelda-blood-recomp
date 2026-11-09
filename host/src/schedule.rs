//! Admit the main guest thread and point its register file at that stack.
//!
//! `kern_main_thread` commits the top 1 MiB of the stack region, takes a core,
//! and sets SP. `thr_new` sets `tpidr` and `tpidrro_el0`.

use cpu::Cpu;
use kernel::{Kernel, MAIN_STACK_BYTES, ThreadId};
use memory::{AddressSpace, GuestAddr};

use crate::error::Error;

/// Main thread after `spawn_main`.
///
/// `kernel` owns the thread record for the rest of the call.
pub struct Scheduled {
    #[allow(dead_code)]
    pub kernel: Kernel,
    #[allow(dead_code)]
    pub main: ThreadId,
    pub handle: u32,
    pub cpu: Cpu,
}

/// Commit the main stack and schedule the main thread on a core.
pub fn schedule(space: &mut AddressSpace) -> Result<Scheduled, Error> {
    let layout = space.layout().map_err(Error::Memory)?;
    let region = layout.stack.base.get();
    let size = layout.stack.size;
    let base = region + size - MAIN_STACK_BYTES;
    space
        .commit_stack(GuestAddr::new(base), MAIN_STACK_BYTES)
        .map_err(Error::Memory)?;
    let mut kernel = Kernel::new();
    let main = kernel.spawn_main(region, size).map_err(Error::Schedule)?;
    let thread = kernel.thread(main).map_err(Error::Schedule)?;
    if thread.current_core.is_none() {
        return Err(Error::Unscheduled);
    }
    let handle = thread.handle.raw();
    let cpu = cpu_for(thread);
    Ok(Scheduled {
        kernel,
        main,
        handle,
        cpu,
    })
}

fn cpu_for(thread: &kernel::GuestThread) -> Cpu {
    Cpu {
        x: [0; 32],
        sp: thread.stack_top,
        pc: 0,
        nzcv: 0,
        tpidr: thread.tls,
        tpidrro: thread.tlr,
        excl_addr: u64::MAX,
        excl_val: 0,
        thread: std::ptr::null_mut(),
        fpcr: 0,
        fpsr: 0,
        excl_val_hi: 0,
        guest_jumps: std::ptr::null_mut(),
        _pad: [0; 160],
        v: [0; 32],
    }
}
