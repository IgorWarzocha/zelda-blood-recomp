//! SDK catalog ownership. The C island alone owns execution state and stacks.

use std::collections::HashMap;
use std::sync::Arc;

use compiled_guest::{FiberTarget, NativeFiber, NativeGuest};

use crate::fault::BootFault;

#[derive(Default)]
pub(crate) struct State {
    fibers: HashMap<u64, NativeFiber>,
}

impl State {
    pub(super) fn initialize(
        &mut self,
        native: &Arc<NativeGuest>,
        args: [u64; 8],
    ) -> Result<(), BootFault> {
        let [address, entry, arg, stack, size, ..] = args;
        if address == 0 || entry == 0 || size == 0 || stack.checked_add(size).is_none() {
            return Err(fault("invalid InitializeFiber address, entry or stack"));
        }
        if let Some(previous) = self.fibers.get_mut(&address) {
            // Running/reserved fibers reject finalization before any state is
            // removed. Inactive C stacks contain no suspended Rust frames.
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

    pub(super) fn finalize(&mut self, address: u64) -> Result<(), BootFault> {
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
    pub(super) fn target(&self, address: u64) -> Result<FiberTarget, BootFault> {
        self.fibers
            .get(&address)
            .ok_or_else(|| fault("SwitchToFiber target is not initialized"))?
            .target()
            .map_err(native_fault)
    }

    pub(super) fn returned(&self, address: u64, next: u64) -> Result<FiberTarget, BootFault> {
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

pub(super) fn fault(detail: impl Into<String>) -> BootFault {
    BootFault::NativeThread {
        detail: detail.into(),
    }
}

fn native_fault(error: compiled_guest::RunError) -> BootFault {
    fault(format!("native fiber: {error}"))
}
