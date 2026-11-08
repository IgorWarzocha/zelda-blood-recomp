//! Guest threads, virtual-core scheduling, and supervisor calls.
//!
//! [`Kernel::new`] builds an empty handle table, thread set, and virtual-core
//! map. Scheduling, waits, fiber switches, and SVC effects return
//! [`KernelError::Unimplemented`].
//!
//! [`svc::classify`] names each immediate this entry owns: kernel calls,
//! memory and IPC calls routed onward, process entry calls, and the named
//! rejects from `svc.c`.

pub mod core;
pub mod id;
pub mod svc;
pub mod thread;

pub use core::{CoreGate, CoreMaskUpdate, CoreStats, PreemptMode, VirtualCores};
pub use id::{
    AffinityMask, CoreId, CreateCore, EventEnd, EventId, FiberId, Handle, HandleKind, HandleObject,
    HandleTable, KernelError, KernelResult, Priority, SessionId, ThreadId, TransferMemoryId,
    WaitKind,
};
pub use svc::{classify, Registers, Svc, SvcOwner};
pub use thread::{
    AddressSignal, AddressWait, Fiber, FiberInit, FiberState, FiberTable, GuestSpan, GuestThread,
    SchedState, ThreadPrefix, ThreadSet, ThreadStateQuery, Wait,
};

/// Handle table, guest threads, fibers, and virtual cores.
///
/// The C kernel keeps these behind one mutex. One `Kernel` value is that owner.
#[derive(Clone, Debug)]
pub struct Kernel {
    pub threads: ThreadSet,
    pub cores: VirtualCores,
    pub handles: HandleTable,
    pub fibers: FiberTable,
    pub probes: thread::ProbeHooks,
}

impl Kernel {
    pub fn new() -> Self {
        Self {
            threads: ThreadSet::new(),
            cores: VirtualCores::new(),
            handles: HandleTable::new(),
            fibers: FiberTable::new(),
            probes: thread::ProbeHooks::default(),
        }
    }

    /// SVC entry. The immediate is classified and then left unimplemented.
    pub fn call_svc(
        &mut self,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<svc::SvcHandled, KernelError> {
        let _ = self;
        svc::dispatch(imm, regs)
    }
}

impl Default for Kernel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_kernel_is_empty() {
        let kernel = Kernel::new();
        assert!(kernel.threads.threads.is_empty());
        assert!(kernel.threads.wait.is_empty());
        assert_eq!(kernel.threads.next_id.raw(), id::FIRST_THREAD_ID);
        assert_eq!(kernel.cores.owners.len(), id::CORE_COUNT);
        assert!(kernel.cores.owners.iter().all(Option::is_none));
        assert_eq!(kernel.cores.stats().held_now, 0);
        assert_eq!(kernel.handles.capacity(), id::HANDLE_CAP);
        assert!(kernel.fibers.fibers.is_empty());
        assert!(!kernel.probes.condvar_old_order);
    }
}
