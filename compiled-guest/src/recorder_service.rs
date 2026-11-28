//! A separately negotiated scalar recorder capability, with full fallback.
use cpu::Cpu;
use std::ffi::c_void;

/// The SDK operation completed exactly once. A late revocation asks the bridge to run
/// the ordinary post-call rendezvous without dispatching that operation again.
#[repr(u32)]
#[derive(Clone, Copy)]
pub enum RecorderResult {
    Declined = 0,
    Completed = 1,
    Checkpoint = 2,
}

/// The bridge anchors the remaining horizon before invoking the provider and
/// takes the minimum with its existing deadline, so success cannot renew it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RecorderReceipt {
    pub remaining_ns: u64,
    pub result: u32,
    pub reserved: u32,
}

/// Opaque receiving-host tokens for one sealed synthetic slot. Ordinary
/// dispatch borrows the same resolved registration on a typed decline.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostCallSlot {
    pub ordinary: u64,
    pub recorder: u64,
}

pub(crate) type Record =
    unsafe extern "C" fn(*mut c_void, *mut Cpu, HostCallSlot) -> RecorderReceipt;

#[repr(C)]
pub struct RecorderService {
    pub(crate) slots: *const HostCallSlot,
    pub(crate) slot_count: usize,
    pub(crate) invoke: Record,
}

impl RecorderService {
    /// # Safety
    /// The provider runs with guest FP state installed and must not unwind,
    /// allocate, destroy retained owners, alter FP controls, access guest
    /// memory, block, drive the scheduler or re-enter guest execution.
    /// It may try-lock its already retained original recorder and apply only
    /// completely prequalified integer scalar operations. All decline paths
    /// must precede observable effects. The original callback identity,
    /// recorder tombstone, command-byte accounting and error order remain
    /// authoritative. Only pc and x0 may be updated for a completed scalar result.
    ///
    /// Consume the receiving worker's original DispatchLease and stop state
    /// both before and after success. Never renew either scheduling horizon.
    /// Return the post-write remaining horizon, bounded by the original grant.
    /// A completed operation whose admission expired returns Checkpoint; the
    /// host must implement Event::RecorderCompleted as the original post-call
    /// rendezvous, not as another SDK dispatch. Replace/drop strong recorder
    /// owners and report counters only on the ordinary host-FP callback path.
    /// The context is the live Host that supplied this capability. Do not
    /// retain that pointer; a fiber rebind substitutes the receiving Host.
    /// The table must remain live and immutable throughout every such loan;
    /// slot N describes the original registration at HOSTFN_BASE + 16 * N.
    /// The opaque ordinary token is nonzero; zero recorder means ordinary
    /// only. The receiving host interprets both tokens from this exact table.
    pub unsafe fn new(slots: &[HostCallSlot], invoke: Record) -> Self {
        Self {
            slots: slots.as_ptr(),
            slot_count: slots.len(),
            invoke,
        }
    }
}
