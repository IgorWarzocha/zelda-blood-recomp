use compiled_guest::FiberTarget;
use cpu::Cpu;

use super::{actions, state::fault};
use crate::{active, fault::BootFault};

pub(super) extern "C" fn initialize(cpu: *mut Cpu) {
    run(cpu, |cpu| {
        let (native, fibers) = active::with_rest(|rest| (rest.native.clone(), rest.fibers.clone()));
        let mut args = [0; 8];
        args.copy_from_slice(&cpu.x[..8]);
        fibers
            .lock()
            .map_err(|_| fault("native fiber catalog poisoned"))?
            .initialize(&native, args)
    });
}

pub(super) extern "C" fn finalize(cpu: *mut Cpu) {
    run(cpu, |cpu| {
        let fibers = active::with_rest(|rest| rest.fibers.clone());
        fibers
            .lock()
            .map_err(|_| fault("native fiber catalog poisoned"))?
            .finalize(cpu.x[0])
    });
}

pub(super) extern "C" fn switch(cpu: *mut Cpu) {
    run(cpu, |cpu| {
        let (native, fibers) = active::with_rest(|rest| (rest.native.clone(), rest.fibers.clone()));
        let current = native.current_fiber();
        let address = cpu.x[0];
        if address == current {
            return if address == 0 {
                Err(fault("SwitchToFiber(NULL) outside a native fiber"))
            } else {
                Ok(())
            };
        }
        let target = if address == 0 {
            FiberTarget::Thread
        } else {
            fibers
                .lock()
                .map_err(|_| fault("native fiber catalog poisoned"))?
                .target(address)?
        };
        actions::queue(target)
    });
}

pub(super) extern "C" fn current(cpu: *mut Cpu) {
    run(cpu, |cpu| {
        let native = active::with_rest(|rest| rest.native.clone());
        cpu.x[0] = native.current_fiber();
        Ok(())
    });
}

fn run(cpu: *mut Cpu, body: impl FnOnce(&mut Cpu) -> Result<(), BootFault>) {
    if active::with_rest(|rest| rest.error.is_some()) {
        actions::cancel_switch();
        return;
    }
    let result = if cpu.is_null() {
        Err(fault("null CPU in native fiber callback"))
    } else {
        // SAFETY: synchronous host dispatch grants the callback exclusive CPU
        // access. No CPU reference or Rust callback frame crosses the C swap.
        body(unsafe { &mut *cpu })
    };
    if let Err(error) = result {
        actions::cancel_switch();
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        });
    }
}
