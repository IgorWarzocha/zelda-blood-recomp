//! Guest threads, virtual-core scheduling, and supervisor calls.
//!
//! One [`Kernel`] value is the C kernel lock. Wake order is the lowest priority value,
//! then the earliest waiter. [`Kernel::call_svc`] checkpoints, runs the body, and parks
//! the caller when the C call would wait.

#![forbid(unsafe_code)]

mod address;
mod address_queue;
mod away;
mod buffer;
mod close;
pub mod core;
mod coresched;
mod drive;
mod dispatch_lease;
pub use dispatch_lease::DispatchLease;
mod entry;
mod event;
mod fiber;
mod guestmem;
mod handle;
mod hostsvc;
pub mod id;
mod life;
mod lock;
mod lock_queue;
mod lookup;
mod native;
mod object_id;
mod phase;
mod return_ticket;
pub use return_ticket::NativeReturn;
mod preempt;
mod priorities;
mod progress;
mod query;
mod spawn;
mod step;
pub mod svc;
mod svc_owner;
mod sync_queue;
mod syncwait;
pub mod thread;
mod thread_svc;
mod timers;
mod wait;

pub use crate::core::{
    CoreGate, CoreMaskUpdate, CoreStats, IdealCoreArg, PreemptMode, VirtualCores,
};
pub use close::IpcClosed;
pub use fiber::{Fiber, FiberInit, FiberState, FiberTable};
pub use handle::{EventEnd, Handle, HandleKind, HandleObject, HandleTable};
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
    MAIN_STACK_BYTES, SYM_FINALIZE_FIBER, SYM_GET_CURRENT_FIBER, SYM_INITIALIZE_FIBER,
    SYM_SWITCH_TO_FIBER, SchedState, THREAD_OBJECT_BYTES, TLR_BYTES, TLR_DISABLE_COUNT, TLR_HANDLE,
    TLR_INTERRUPT_FLAG, TLR_THREAD_OBJECT, TLS_BYTES, ThreadPrefix, ThreadSet, ThreadStateQuery,
    WAIT_SYNC_MAX, Wait,
};

/// Handle table, guest threads, fibers, and virtual cores.
/// All guest memory uses the shared map supplied to [`Kernel::with_memory`].
#[derive(Debug)]
pub struct Kernel {
    pub threads: ThreadSet,
    pub cores: VirtualCores,
    pub handles: HandleTable,
    pub fibers: FiberTable,
    pub(crate) words: guestmem::GuestWords,
    pub(crate) now_ns: u64,
    native_horizon: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) native_wakes: Vec<ThreadId>,
    pub(crate) timers: timers::Timers,
    pub(crate) address_waiters: address_queue::AddressQueue,
    pub(crate) lock_waiters: lock_queue::LockQueue,
    pub(crate) condvar_waiters: address_queue::AddressQueue,
    pub(crate) sync_waiters: sync_queue::SyncQueue,
    pub(crate) progress: progress::ProgressQueue,
    pub(crate) seq: u64,
    pub(crate) acting: Option<ThreadId>,
    pub(crate) host_track: bool,
    pub(crate) events: std::collections::HashMap<EventId, event::EventRec>,
    pub(crate) next_event: u64,
    pub(crate) process_exit: Option<u32>,
    pub(crate) entropy: u64,
    pub(crate) exception_page: Option<u64>,
    pub(crate) debug_text: Vec<Vec<u8>>,
    pub(crate) ipc_closed: Vec<close::IpcClosed>,
    pub(crate) last_break: Option<(u64, u32)>,
    pub(crate) spin_on: bool,
    pub(crate) spin_handoff_ns: u64,
}

impl Kernel {
    /// All memory and allocation use this exact shared map.
    /// Mapping faults and poisoned locks are fatal.
    pub fn with_memory(space: std::sync::Arc<std::sync::Mutex<memory::AddressSpace>>) -> Self {
        Self {
            threads: ThreadSet::new(),
            cores: VirtualCores::new(),
            handles: HandleTable::new(),
            fibers: FiberTable::new(),
            words: guestmem::GuestWords::new(space),
            now_ns: 0,
            native_horizon: Default::default(),
            native_wakes: Vec::new(),
            timers: timers::Timers::default(),
            address_waiters: address_queue::AddressQueue::default(),
            lock_waiters: lock_queue::LockQueue::default(),
            condvar_waiters: address_queue::AddressQueue::default(),
            sync_waiters: sync_queue::SyncQueue::default(),
            progress: progress::ProgressQueue::default(),
            seq: 0,
            acting: None,
            host_track: false,
            events: std::collections::HashMap::new(),
            next_event: 1,
            process_exit: None,
            entropy: 0,
            exception_page: None,
            debug_text: Vec::new(),
            ipc_closed: Vec::new(),
            last_break: None,
            spin_on: true,
            spin_handoff_ns: 50_000,
        }
    }

    pub fn now(&self) -> u64 {
        self.now_ns
    }

    pub fn threads_created(&self) -> u64 {
        self.threads.created
    }
}
