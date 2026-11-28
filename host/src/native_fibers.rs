//! Fiber calls must not execute the SDK's raw register-context swap as lifted
//! code. The native bridge must switch only after Rust callbacks have returned.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use compiled_guest::{FiberTarget, NativeFiber, NativeGuest};
use cpu::Cpu;
use host_cb::HostEntry;

use crate::{active, fault::BootFault};

pub(crate) const OVERRIDES: &[HostEntry] = &[
    HostEntry {
        name: kernel::SYM_INITIALIZE_FIBER,
        function: initialize,
    },
    HostEntry {
        name: kernel::SYM_FINALIZE_FIBER,
        function: finalize,
    },
    HostEntry {
        name: kernel::SYM_SWITCH_TO_FIBER,
        function: switch,
    },
    HostEntry {
        name: kernel::SYM_GET_CURRENT_FIBER,
        function: current,
    },
];

thread_local! {
    static SWITCH: RefCell<Option<FiberTarget>> = const { RefCell::new(None) };
}

pub(crate) fn take_switch() -> Option<FiberTarget> {
    SWITCH.with(|slot| slot.borrow_mut().take())
}

pub(crate) fn cancel_switch() {
    // Dropping an unconsumed destination releases its C-side reservation.
    drop(take_switch());
}

fn queue(target: FiberTarget) -> Result<(), BootFault> {
    SWITCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return Err(fault("a native fiber switch is already queued"));
        }
        *slot = Some(target);
        Ok(())
    })
}

/// Natural fiber returns choose their next C continuation after the host
/// callback unwinds, just like an explicit SDK SwitchToFiber request.
pub(crate) fn returned(address: u64, next: u64) -> Result<(), BootFault> {
    let fibers = active::with_rest(|rest| rest.fibers.clone());
    let target = fibers
        .lock()
        .map_err(|_| fault("native fiber catalog poisoned"))?
        .returned(address, next)?;
    queue(target)
}

#[derive(Default)]
pub(crate) struct State {
    fibers: HashMap<u64, NativeFiber>,
}

impl State {
    fn initialize(&mut self, native: &Arc<NativeGuest>, args: [u64; 8]) -> Result<(), BootFault> {
        let [address, entry, arg, stack, size, ..] = args;
        if address == 0 || entry == 0 || size == 0 || stack.checked_add(size).is_none() {
            return Err(fault("invalid InitializeFiber address, entry or stack"));
        }
        if let Some(previous) = self.fibers.get_mut(&address) {
            previous.finalize().map_err(native_fault)?;
            self.fibers.remove(&address);
        } else if self.fibers.len() >= kernel::FiberTable::CAP {
            return Err(fault("native fiber catalog is full"));
        }
        // SAFETY: the process keeps guest mappings/native library alive until
        // all workers join. The island reserves its own guarded native stack;
        // it does not borrow this callback or the OS worker's base CPU.
        let fiber = unsafe { native.create_fiber(address, entry, arg, stack, size) }
            .map_err(native_fault)?;
        self.fibers.insert(address, fiber);
        Ok(())
    }

    fn finalize(&mut self, address: u64) -> Result<(), BootFault> {
        self.fibers
            .get_mut(&address)
            .ok_or_else(|| fault("FinalizeFiber target is not initialized"))?
            .finalize()
            .map_err(native_fault)?;
        self.fibers.remove(&address);
        Ok(())
    }

    /// The returned token reserves the destination before the catalog mutex is
    /// released, closing the race with another worker finalizing that fiber.
    fn target(&self, address: u64) -> Result<FiberTarget, BootFault> {
        self.fibers
            .get(&address)
            .ok_or_else(|| fault("SwitchToFiber target is not initialized"))?
            .target()
            .map_err(native_fault)
    }

    fn returned(&self, address: u64, next: u64) -> Result<FiberTarget, BootFault> {
        let source = self
            .fibers
            .get(&address)
            .ok_or_else(|| fault("return from an unregistered native fiber"))?;
        if !source.is_finished() {
            return Err(fault("native fiber return arrived before completion"));
        }
        if next == 0 {
            Ok(FiberTarget::Thread)
        } else {
            self.target(next)
        }
    }
}

extern "C" fn initialize(cpu: *mut Cpu) {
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

extern "C" fn finalize(cpu: *mut Cpu) {
    run(cpu, |cpu| {
        let fibers = active::with_rest(|rest| rest.fibers.clone());
        fibers
            .lock()
            .map_err(|_| fault("native fiber catalog poisoned"))?
            .finalize(cpu.x[0])
    });
}

extern "C" fn switch(cpu: *mut Cpu) {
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
        queue(target)
    });
}

extern "C" fn current(cpu: *mut Cpu) {
    run(cpu, |cpu| {
        let native = active::with_rest(|rest| rest.native.clone());
        cpu.x[0] = native.current_fiber();
        Ok(())
    });
}

fn run(cpu: *mut Cpu, body: impl FnOnce(&mut Cpu) -> Result<(), BootFault>) {
    if active::with_rest(|rest| rest.error.is_some()) {
        cancel_switch();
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
        cancel_switch();
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        });
    }
}

fn fault(detail: impl Into<String>) -> BootFault {
    BootFault::NativeThread {
        detail: detail.into(),
    }
}

fn native_fault(error: compiled_guest::RunError) -> BootFault {
    fault(format!("native fiber: {error}"))
}
