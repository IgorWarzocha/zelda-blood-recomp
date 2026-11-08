//! Guest threads, their waits, and guest fibers.
//!
//! One guest thread is one host thread. Wake order is the lowest priority
//! value, then earliest [`Wait::seq`]. The running `Cpu` stays with the
//! generated-code ABI.

use crate::id::{
    AffinityMask, CoreId, CreateCore, FiberId, Handle, KernelError, Priority, ThreadId, WaitKind,
};

/// Host stack reserved for each guest thread.
pub const HOST_STACK_BYTES: u64 = 256 << 20;
/// Thread-local region the SDK addresses through `tpidrro_el0`.
pub const TLR_BYTES: u64 = 0x200;
/// Bytes after the TLR holding the current-thread object (`TLR+0x1F8`).
pub const THREAD_OBJECT_BYTES: u64 = 0x400;
pub const TLS_BYTES: u64 = 0x2000;
/// Main thread stack from `main.npdm`.
pub const MAIN_STACK_BYTES: u64 = 1 << 20;
/// `WaitSynchronization` rejects a count above this.
pub const WAIT_SYNC_MAX: usize = 64;

/// Spin-lock disable count. SVC 0x36 runs after the SDK clears it.
pub const TLR_DISABLE_COUNT: u64 = 0x100;
/// Set when a preemption was deferred. SVC 0x36 clears it.
pub const TLR_INTERRUPT_FLAG: u64 = 0x102;
/// Horizon publishes the thread handle here. Slim mutexes use it as the owner tag.
pub const TLR_HANDLE: u64 = 0x110;
pub const TLR_THREAD_OBJECT: u64 = 0x1F8;

pub const SYM_INITIALIZE_FIBER: &str =
    "_ZN2nn2os15InitializeFiberEPNS0_9FiberTypeEPFS2_PvES3_S3_mi";
pub const SYM_FINALIZE_FIBER: &str = "_ZN2nn2os13FinalizeFiberEPNS0_9FiberTypeE";
pub const SYM_SWITCH_TO_FIBER: &str = "_ZN2nn2os13SwitchToFiberEPNS0_9FiberTypeE";
pub const SYM_GET_CURRENT_FIBER: &str = "_ZN2nn2os15GetCurrentFiberEv";

/// First two words of a guest thread. Host dispatch reads them by offset.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadPrefix {
    pub preempt: i32,
    pub host_depth: i32,
}

/// Scheduler accounting state (`S_*` in `kernel.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SchedState {
    #[default]
    Off,
    Run,
    Core,
    Host,
    Sleep,
    Sync,
    Condvar,
    Lock,
    Address,
}

impl SchedState {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Run => "run",
            Self::Core => "core",
            Self::Host => "host",
            Self::Sleep => "sleep",
            Self::Sync => "sync",
            Self::Condvar => "cv",
            Self::Lock => "lock",
            Self::Address => "addr",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestSpan {
    pub base: u64,
    pub size: u64,
}

/// Current wait. `seq` is registration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    pub kind: WaitKind,
    pub address: u64,
    pub key: u64,
    pub tag: u32,
    pub result: u32,
    pub seq: u64,
    /// Owner handle, key, address, or the first waited handle.
    pub object: u64,
}

impl Default for Wait {
    fn default() -> Self {
        Self {
            kind: WaitKind::None,
            address: 0,
            key: 0,
            tag: 0,
            result: 0,
            seq: 0,
            object: 0,
        }
    }
}

/// WaitForAddress type argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AddressWait {
    /// Type 0. Wait while the 32-bit word is less than the value.
    IfLessThan = 0,
    /// Type 1. Same comparison, then decrement the word before waiting.
    IfLessThanDecrement = 1,
    /// Type 2. Wait while the 32-bit word equals the value.
    IfEqual = 2,
    /// Type 3. Wait while the aligned 64-bit word equals the value.
    IfEqual64 = 3,
}

/// SignalToAddress type argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AddressSignal {
    /// Type 0. Wake waiters and leave the word alone.
    Wake = 0,
    /// Type 1. Increment the word when it equals the value, then wake.
    IncrementIfEqual = 1,
    /// Type 2. Rewrite the word from the waiter count, then wake.
    ModifyByWaiters = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestThread {
    pub prefix: ThreadPrefix,
    pub handle: Handle,
    pub id: ThreadId,
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,
    pub priority: Priority,
    pub ideal_core: CoreId,
    pub affinity: AffinityMask,
    pub started: bool,
    pub exited: bool,
    pub closed: bool,
    pub cancel_sync: bool,
    pub is_main: bool,
    pub wait: Wait,
    pub sched: SchedState,
    /// Core held while guest code runs. `None` while the thread is blocked.
    pub current_core: Option<CoreId>,
    pub core_seq: u64,
    pub tlr: u64,
    pub tls: u64,
    pub fiber: Option<FiberId>,
    pub exit_pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateThreadArgs {
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,
    pub priority: Priority,
    pub core: CreateCore,
}

/// Answer for `kern_thread_state`. Exited is the C sentinel 100.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStateQuery {
    Waiting(WaitKind),
    Exited,
    BadHandle,
}

#[derive(Clone, Debug)]
pub struct ThreadSet {
    pub threads: Vec<GuestThread>,
    /// Registration order. Wake picks the lowest priority value, then the smallest `seq`.
    pub wait: Vec<ThreadId>,
    pub next_id: ThreadId,
    pub created: u64,
    pub main: Option<ThreadId>,
    pub main_stack: Option<GuestSpan>,
}

impl ThreadSet {
    pub fn new() -> Self {
        Self {
            threads: Vec::new(),
            wait: Vec::new(),
            next_id: ThreadId::from_raw(crate::id::FIRST_THREAD_ID),
            created: 0,
            main: None,
            main_stack: None,
        }
    }

    pub fn create(&mut self, args: CreateThreadArgs) -> Result<Handle, KernelError> {
        let _ = args;
        Err(KernelError::Unimplemented)
    }

    pub fn start(&mut self, handle: Handle) -> Result<(), KernelError> {
        let _ = handle;
        Err(KernelError::Unimplemented)
    }

    pub fn exit(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let _ = id;
        Err(KernelError::Unimplemented)
    }

    /// `ns` above zero sleeps. Zero, -1, and -2 yield.
    pub fn sleep(&mut self, id: ThreadId, ns: i64) -> Result<(), KernelError> {
        let _ = (id, ns);
        Err(KernelError::Unimplemented)
    }

    pub fn state(&self, handle: Handle) -> Result<ThreadStateQuery, KernelError> {
        let _ = handle;
        Err(KernelError::Unimplemented)
    }
}

impl Default for ThreadSet {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiberState {
    New,
    Started,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fiber {
    pub id: FiberId,
    pub addr: u64,
    pub func: u64,
    pub arg: u64,
    pub stack: u64,
    pub size: u64,
    pub state: FiberState,
    pub running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FiberInit {
    pub addr: u64,
    pub func: u64,
    pub arg: u64,
    pub stack: u64,
    pub size: u64,
    pub flags: u32,
}

/// Guest fibers. A fiber may resume on another thread. Capacity is [`FiberTable::CAP`].
#[derive(Clone, Debug, Default)]
pub struct FiberTable {
    pub fibers: Vec<Fiber>,
}

impl FiberTable {
    pub const CAP: usize = 1024;

    pub fn new() -> Self {
        Self { fibers: Vec::new() }
    }

    pub fn initialize(&mut self, init: FiberInit) -> Result<FiberId, KernelError> {
        let _ = init;
        Err(KernelError::Unimplemented)
    }

    pub fn finalize(&mut self, addr: u64) -> Result<(), KernelError> {
        let _ = addr;
        Err(KernelError::Unimplemented)
    }

    pub fn switch_to(&mut self, thread: ThreadId, addr: u64) -> Result<(), KernelError> {
        let _ = (thread, addr);
        Err(KernelError::Unimplemented)
    }

    pub fn current(&self, thread: ThreadId) -> Result<Option<u64>, KernelError> {
        let _ = thread;
        Err(KernelError::Unimplemented)
    }
}

/// Probe hooks from `kernel.h`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProbeHooks {
    /// Release the lock before publishing the condvar key.
    pub condvar_old_order: bool,
    /// Called after that release, while the kernel lock is held.
    pub condvar_after_release: Option<fn()>,
    /// SVC 0x07 calls this instead of leaving the process.
    pub exit_process: Option<fn(u32)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sched_state_names_match_the_trace_table() {
        assert_eq!(SchedState::Off.name(), "off");
        assert_eq!(SchedState::Address.name(), "addr");
        assert_eq!(SchedState::Condvar.name(), "cv");
    }

    #[test]
    fn thread_prefix_leads_with_the_host_words() {
        assert_eq!(std::mem::size_of::<ThreadPrefix>(), 8);
        assert_eq!(std::mem::offset_of!(ThreadPrefix, host_depth), 4);
    }
}
