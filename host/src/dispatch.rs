//! Dispatch one guest or host address during entry.
//!
//! A registered native body runs as that guest function. A sealed host-callback
//! address runs through the host registry. Any other address is a missing
//! lifted function: entry records that and returns.

use host_cb::HostCallTarget;

use crate::active;
use crate::fault::BootFault;
use crate::plan::label;

enum Step {
    Stop,
    Body(cpu::GuestFn),
    Host,
}

/// `rt_dispatch` for the boot call. Host callbacks and native stand-ins come
/// back here.
pub(crate) extern "C" fn dispatch(cpu: *mut cpu::Cpu) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: `rt_call` passes the exclusive register file for this entry.
    let pc = unsafe { (*cpu).pc };
    let step = active::with_boot(|boot| decide(boot, pc));
    match step {
        Step::Stop => {}
        Step::Body(body) => body(cpu),
        Step::Host => call_host(cpu),
    }
}

fn decide(boot: &mut active::Boot, pc: u64) -> Step {
    if boot.rest.error.is_some() {
        return Step::Stop;
    }
    if let Some(body) = boot.rest.bodies.get(&pc).copied() {
        if pc == boot.rest.nnmain {
            boot.rest.nnmain_entered = true;
        }
        return Step::Body(body);
    }
    match boot.registry.lookup(host_cb::GuestAddr::new(pc)) {
        Some(HostCallTarget::ReturnSentinel) => Step::Stop,
        Some(_) => Step::Host,
        None => {
            let what = label(boot.rest.start, boot.rest.nnmain, &boot.rest.modules, pc);
            boot.rest.error = Some(BootFault::NoBody { what, addr: pc });
            Step::Stop
        }
    }
}

fn call_host(cpu: *mut cpu::Cpu) {
    let registry = active::registry_ptr();
    // SAFETY: `registry` is the boot registry. `dispatch` releases its lock
    // before the host function runs, and that function borrows `Rest`, not the
    // registry field. `cpu` is the register file for this entry.
    let result = unsafe { (*registry).dispatch(&mut *cpu) };
    if let Err(err) = result {
        if matches!(err, host_cb::Error::ReturnSentinel { .. }) {
            return;
        }
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(BootFault::Host(err));
            }
        });
    }
}
