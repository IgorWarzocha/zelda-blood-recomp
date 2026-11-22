//! Integer-only answers owned by the live scheduler view, with full fallback.

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ServiceLease {
    pub value: u64,
    /// Zero declines the service. A grant is measured before returning and
    /// cannot outlive the original scheduler horizon or exceed 250,000 ns.
    pub remaining_ns: u64,
}

#[derive(Clone, Copy)]
pub struct LeaseService {
    pub(crate) invoke: unsafe extern "C" fn(*mut std::ffi::c_void, u32, u64, u64) -> ServiceLease,
}

impl LeaseService {
    /// # Safety
    /// The provider must use only integer operations and must not unwind,
    /// change FP controls, read or write guest memory, enter the scheduler,
    /// acquire a guest/GPU owner, or re-enter guest execution. It may only
    /// consume its current worker's original live scheduler capability.
    /// The opaque argument is the same Host instance that created this
    /// capability. Cast it only to that concrete type and do not retain it.
    /// The scalar arguments are SVC number, x0 and register PC. Keep any host
    /// grant memo coherent with the returned lease before completing the call.
    /// A miss must have no guest-visible effects. Successful SleepThread
    /// yields must preserve their original memory-ordering fence. Returning
    /// a service must never renew the scheduler's published horizon.
    pub unsafe fn new(
        invoke: unsafe extern "C" fn(*mut std::ffi::c_void, u32, u64, u64) -> ServiceLease,
    ) -> Self {
        Self { invoke }
    }
}

const _: () = assert!(size_of::<ServiceLease>() == 16);
