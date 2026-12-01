//! The C island can consume an already published scheduler answer directly.
use crate::active;
use compiled_guest::{LeaseService, ServiceLease};
use std::time::Duration;

pub(super) fn service() -> LeaseService {
    unsafe extern "C" fn invoke(
        context: *mut std::ffi::c_void,
        imm: u32,
        x0: u64,
        pc: u64,
    ) -> ServiceLease {
        if !matches!(imm, 0x0b | 0x10) {
            return ServiceLease::default();
        }
        // SAFETY: only Callbacks supplies this capability. The library passes
        // its live Host pointer; fiber rebind replaces it with the receiver's.
        let callbacks = unsafe { &mut *context.cast::<super::Callbacks>() };
        let start = callbacks.cached_now();
        let service = active::with_rest(|rest| {
            let lease = rest.dispatch_lease.as_ref()?;
            let now = callbacks.workers.now_at(start);
            if !callbacks.workers.integer_service_ready(now) {
                return None;
            }
            let (value, remaining) = lease.service(imm, x0, now)?;
            if pc == rest.nnmain {
                rest.nnmain_entered = true;
            }
            Some((value, remaining.min(super::GRANT_NS)))
        });
        let Some((value, remaining_ns)) = service else {
            callbacks.clock_stride = 0;
            return ServiceLease::default();
        };
        // Match the original successful SVC path. A shortened live horizon
        // must also replace the Host's older memo before a later callback.
        callbacks.covered_until = start + Duration::from_nanos(remaining_ns);
        if remaining_ns <= 24_000 {
            callbacks.clock_stride = 0;
        }
        ServiceLease {
            value,
            remaining_ns,
        }
    }
    // SAFETY: invoke reads the receiving worker's live owner, waiter mask,
    // timer horizon and stop state. All operations are integer-only. The
    // original DispatchLease::service performs the yield fence. No logging,
    // allocation, owner lock, scheduler drive or guest-memory access occurs.
    unsafe { LeaseService::new(invoke) }
}
