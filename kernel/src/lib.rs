//! Guest threads, virtual-core scheduling, and supervisor calls.
//!
//! One [`Kernel`] value is the C kernel lock. Wake order is the lowest priority value,
//! then the earliest waiter. [`Kernel::call_svc`] checkpoints, runs the body, and parks
//! the caller when the C call would wait.

#![forbid(unsafe_code)]

mod address;
mod away;
mod close;
pub mod core;
mod coresched;
mod drive;
mod entry;
mod event;
mod fiber;
mod guestmem;
mod handle;
mod hostsvc;
pub mod id;
mod life;
mod lock;
mod lookup;
mod modelmem;
mod object_id;
mod phase;
mod preempt;
mod query;
mod spawn;
mod step;
pub mod svc;
mod svc_owner;
mod syncwait;
pub mod thread;
mod thread_svc;
mod wait;

pub use crate::core::{
    CoreGate, CoreMaskUpdate, CoreStats, IdealCoreArg, PreemptMode, VirtualCores,
};
pub use close::IpcClosed;
pub use fiber::{Fiber, FiberInit, FiberState, FiberTable};
pub use handle::{EventEnd, Handle, HandleKind, HandleObject, HandleTable};
pub use hostsvc::LayoutInfo;
pub use id::{
    AffinityMask, CORE_COUNT, CORE_MASK, CoreId, CreateCore, EventId, FIRST_THREAD_ID, Fault,
    FiberId, HANDLE_CAP, KernelError, KernelResult, PRIORITY_MASK, PRIORITY_MAX, PRIORITY_MIN,
    Priority, SessionId, ThreadId, TransferMemoryId, WAITERS_BIT, WaitKind,
};
pub use phase::FiberRegs;
pub use phase::Phase;
pub use query::{QueryView, clip_main_stack, overlaps_main_stack};
pub use step::{Stop, SvcStep};
pub use svc::{Registers, Svc, SvcHandled, SvcOwner, classify, known};
pub use thread::{
    AddressSignal, AddressWait, CreateThreadArgs, GuestSpan, GuestThread, HOST_STACK_BYTES,
    MAIN_STACK_BYTES, ProbeHooks, SYM_FINALIZE_FIBER, SYM_GET_CURRENT_FIBER, SYM_INITIALIZE_FIBER,
    SYM_SWITCH_TO_FIBER, SchedState, THREAD_OBJECT_BYTES, TLR_BYTES, TLR_DISABLE_COUNT, TLR_HANDLE,
    TLR_INTERRUPT_FLAG, TLR_THREAD_OBJECT, TLS_BYTES, ThreadPrefix, ThreadSet, ThreadStateQuery,
    WAIT_SYNC_MAX, Wait,
};

/// Handle table, guest threads, fibers, and virtual cores.
/// Use [`Kernel::with_memory`] for live guests; [`Kernel::new`] and `Default`
/// construct the deterministic sparse-memory model.
#[derive(Debug)]
pub struct Kernel {
    pub threads: ThreadSet,
    pub cores: VirtualCores,
    pub handles: HandleTable,
    pub fibers: FiberTable,
    pub probes: ProbeHooks,
    pub(crate) words: guestmem::GuestWords,
    pub(crate) now_ns: u64,
    pub(crate) seq: u64,
    pub(crate) acting: Option<ThreadId>,
    pub(crate) host_track: bool,
    pub(crate) events: Vec<event::EventRec>,
    pub(crate) next_event: u64,
    pub(crate) process_exit: Option<u32>,
    pub(crate) entropy: u64,
    pub(crate) exception_page: Option<u64>,
    pub(crate) layout: Option<LayoutInfo>,
    pub(crate) debug_text: Vec<Vec<u8>>,
    pub(crate) ipc_closed: Vec<close::IpcClosed>,
    pub(crate) last_break: Option<(u64, u32)>,
    pub(crate) spin_on: bool,
    pub(crate) spin_handoff_ns: u64,
}

impl Kernel {
    /// Deterministic sparse, zero-filled model for tests, not a live guest map.
    pub fn new() -> Self {
        Self {
            threads: ThreadSet::new(),
            cores: VirtualCores::new(),
            handles: HandleTable::new(),
            fibers: FiberTable::new(),
            probes: ProbeHooks::default(),
            words: guestmem::GuestWords::new(),
            now_ns: 0,
            seq: 0,
            acting: None,
            host_track: false,
            events: Vec::new(),
            next_event: 1,
            process_exit: None,
            entropy: 0,
            exception_page: None,
            layout: None,
            debug_text: Vec::new(),
            ipc_closed: Vec::new(),
            last_break: None,
            spin_on: true,
            spin_handoff_ns: 50_000,
        }
    }

    /// Live guest kernel. All memory and allocation use this exact shared map.
    /// Mapping faults and poisoned locks are fatal; there is no model fallback.
    pub fn with_memory(space: std::sync::Arc<std::sync::Mutex<memory::AddressSpace>>) -> Self {
        Self {
            words: guestmem::GuestWords::Mapped(space),
            ..Self::new()
        }
    }

    pub fn now(&self) -> u64 {
        self.now_ns
    }

    pub fn threads_created(&self) -> u64 {
        self.threads.created
    }
}

impl Default for Kernel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod kernel_tests {
    use super::*;

    #[test]
    fn new_kernel_is_empty() {
        let kernel = Kernel::new();
        assert!(kernel.threads.threads.is_empty());
        assert_eq!(kernel.threads.next_id.raw(), FIRST_THREAD_ID);
        assert_eq!(kernel.cores.owners.len(), CORE_COUNT);
        assert!(kernel.cores.owners.iter().all(Option::is_none));
        assert!(kernel.cores.wait.is_empty());
        assert_eq!(kernel.cores.stats().held_now, 0);
        assert_eq!(kernel.handles.capacity(), HANDLE_CAP);
        assert!(kernel.fibers.fibers.is_empty());
        assert!(!kernel.probes.condvar_old_order);
    }
}
