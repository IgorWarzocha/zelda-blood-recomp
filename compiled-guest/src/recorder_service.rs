//! A separately negotiated scalar recorder capability, with full fallback.
use cpu::Cpu;
use std::ffi::c_void;

/// The SDK operation completed exactly once. A late revocation asks C to run
/// the ordinary post-call rendezvous without dispatching that operation again.
#[repr(u32)]
#[derive(Clone, Copy)]
pub enum RecorderResult {
    Declined = 0,
    Completed = 1,
    Checkpoint = 2,
}

/// The remaining live horizon is anchored by C before invoking the provider.
/// C takes the minimum with its existing deadline, so a success cannot renew it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RecorderReceipt {
    pub remaining_ns: u64,
    pub result: u32,
    pub reserved: u32,
}

#[derive(Clone, Copy)]
pub struct RecorderService {
    pub(crate) invoke: unsafe extern "C" fn(*mut c_void, *mut Cpu, u64) -> RecorderReceipt,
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
    pub unsafe fn new(
        invoke: unsafe extern "C" fn(*mut c_void, *mut Cpu, u64) -> RecorderReceipt,
    ) -> Self {
        Self { invoke }
    }
}
