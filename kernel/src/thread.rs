//! Guest thread record. Scheduling transitions live next to the operation they perform.

use crate::fiber::FiberRegs;
use crate::handle::{Handle, HandleObject};
use crate::id::{AffinityMask, Fault, FiberId, KernelError, Priority, ThreadId};
use crate::phase::{After, Phase, Ready};
use crate::syncwait::SyncWait;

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

pub const TLR_DISABLE_COUNT: u64 = 0x100;
pub const TLR_INTERRUPT_FLAG: u64 = 0x102;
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
    pub kind: crate::id::WaitKind,
    pub address: u64,
    pub key: u64,
    pub tag: u32,
    pub result: u32,
    pub seq: u64,
    pub object: u64,
}

impl Default for Wait {
    fn default() -> Self {
        Self {
            kind: crate::id::WaitKind::None,
            address: 0,
            key: 0,
            tag: 0,
            result: 0,
            seq: 0,
            object: 0,
        }
    }
}

pub use crate::address::{AddressSignal, AddressWait};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateThreadArgs {
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,
    pub priority: Priority,
    pub core: crate::id::CreateCore,
}

/// Answer for `kern_thread_state`. Exited is the C sentinel 100.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStateQuery {
    Waiting(crate::id::WaitKind),
    Exited,
    BadHandle,
}

#[derive(Clone, Debug)]
pub struct GuestThread {
    pub prefix: ThreadPrefix,
    pub handle: Handle,
    pub id: ThreadId,
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,
    pub priority: Priority,
    /// Ideal core as stored. `SetThreadCoreMask` may write a value outside 0..5.
    pub ideal_core: i32,
    pub affinity: AffinityMask,
    pub started: bool,
    pub exited: bool,
    pub closed: bool,
    pub cancel_sync: bool,
    pub is_main: bool,
    pub wait: Wait,
    pub sched: SchedState,
    pub current_core: Option<crate::id::CoreId>,
    /// Remote `SetThreadCoreMask` left this owner on a core the new mask disallows.
    /// Independent of [`ThreadPrefix::preempt`].
    pub(crate) affinity_handoff: bool,
    pub core_seq: u64,
    pub tlr: u64,
    pub tls: u64,
    pub fiber: Option<FiberId>,
    pub exit_pending: bool,
    pub phase: Phase,
    pub ctx: FiberRegs,
    pub(crate) after: After,
    pub(crate) ready: Option<Ready>,
    pub(crate) native_return: Option<crate::NativeReturn>,
    pub(crate) native_return_armed: bool,
    pub(crate) native_owner: Option<std::sync::Arc<std::sync::atomic::AtomicU8>>,
    pub(crate) inflight: Option<crate::svc::Registers>,
    pub(crate) sync: Option<SyncWait>,
    pub(crate) deadline: Option<u64>,
    pub woke: bool,
    pub waker: u32,
    pub(crate) target: Option<ThreadId>,
    pub(crate) sleep_until: u64,
    pub(crate) in_svc: bool,
    pub(crate) sw_head: u64,
    pub(crate) sw_t0: u64,
    pub(crate) sw_last: u64,
}

const EMPTY_SLOT: u32 = u32::MAX;

#[derive(Clone, Debug)]
pub struct ThreadSet {
    pub threads: Vec<GuestThread>,
    slots: Vec<u32>,
    pub next_id: ThreadId,
    pub created: u64,
    pub main: Option<ThreadId>,
    pub main_stack: Option<GuestSpan>,
}

impl ThreadSet {
    pub fn new() -> Self {
        Self {
            threads: Vec::new(),
            slots: Vec::new(),
            next_id: ThreadId::from_raw(crate::id::FIRST_THREAD_ID),
            created: 0,
            main: None,
            main_stack: None,
        }
    }

    pub fn get(&self, id: ThreadId) -> Option<&GuestThread> {
        self.threads.get(self.index_of(id)?)
    }

    pub fn get_mut(&mut self, id: ThreadId) -> Option<&mut GuestThread> {
        let index = self.index_of(id)?;
        self.threads.get_mut(index)
    }

    #[inline]
    fn slot_offset(id: ThreadId) -> Option<usize> {
        id.raw()
            .checked_sub(crate::id::FIRST_THREAD_ID)
            .and_then(|off| usize::try_from(off).ok())
    }

    #[inline]
    fn index_of(&self, id: ThreadId) -> Option<usize> {
        let off = Self::slot_offset(id)?;
        let slot = *self.slots.get(off)?;
        (slot != EMPTY_SLOT).then_some(slot as usize)
    }

    pub(crate) fn insert(&mut self, thread: GuestThread) {
        let off = Self::slot_offset(thread.id).expect("guest thread id below base");
        if off >= self.slots.len() {
            self.slots.resize(off + 1, EMPTY_SLOT);
        }
        assert!(self.slots[off] == EMPTY_SLOT, "duplicate guest thread id");
        self.slots[off] = self.threads.len() as u32;
        self.created += 1;
        self.threads.push(thread);
    }

    pub(crate) fn remove(&mut self, id: ThreadId) {
        let Some(off) = Self::slot_offset(id) else {
            return;
        };
        let Some(slot) = self.slots.get_mut(off) else {
            return;
        };
        if *slot == EMPTY_SLOT {
            return;
        }
        let index = *slot as usize;
        *slot = EMPTY_SLOT;
        self.threads.remove(index);
        // Keep original iteration order: donation observation and waiter
        // processing must not be reordered by a teardown-time swap_remove.
        for (offset, thread) in self.threads[index..].iter().enumerate() {
            let t_off = Self::slot_offset(thread.id).expect("live thread id");
            self.slots[t_off] = (index + offset) as u32;
        }
    }
}

impl Default for ThreadSet {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::Kernel {
    pub(crate) fn thread_id(&self, handle: Handle) -> Option<ThreadId> {
        if handle == Handle::CURRENT_THREAD {
            return self.acting.filter(|id| self.threads.get(*id).is_some());
        }
        match self.handles.find(handle).copied() {
            Some(HandleObject::Thread(id)) => Some(id),
            _ => None,
        }
    }

    pub fn thread(&self, id: ThreadId) -> Result<&GuestThread, KernelError> {
        self.threads
            .get(id)
            .ok_or(KernelError::Fatal(Fault::NoGuestThread))
    }

    pub(crate) fn thread_mut(&mut self, id: ThreadId) -> Result<&mut GuestThread, KernelError> {
        self.threads
            .get_mut(id)
            .ok_or(KernelError::Fatal(Fault::NoGuestThread))
    }

    pub fn thread_state(&self, handle: Handle) -> ThreadStateQuery {
        let Some(id) = self.thread_id(handle) else {
            return ThreadStateQuery::BadHandle;
        };
        match self.threads.get(id) {
            None => ThreadStateQuery::BadHandle,
            Some(thread) if thread.exited => ThreadStateQuery::Exited,
            Some(thread) => ThreadStateQuery::Waiting(thread.wait.kind),
        }
    }
}
