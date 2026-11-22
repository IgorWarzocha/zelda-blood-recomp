//! The C island can consume an already published scheduler answer directly.
use crate::active;
use compiled_guest::{LeaseService, ServiceLease};
use std::time::{Duration, Instant};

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
        let start = Instant::now();
        let service = active::with_rest(|rest| {
            let lease = rest.dispatch_lease.as_ref()?;
            let now = callbacks.workers.now();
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
            return ServiceLease::default();
        };
        // Match the original successful SVC path. A shortened live horizon
        // must also replace the Host's older memo before a later callback.
        callbacks.covered_until = start + Duration::from_nanos(remaining_ns);
        callbacks.lease_services.succeeded(imm);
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

/// Plain receiving-worker counters. Formatting and clocks stay in the ordinary
/// callback, after the C island has restored the host floating-point environment.
#[derive(Default)]
pub(super) struct Pending {
    yields: u64,
    cores: u64,
    reported: u64,
}

impl Pending {
    fn succeeded(&mut self, imm: u32) {
        if imm == 0x0b {
            self.yields = self.yields.saturating_add(1);
        } else {
            self.cores = self.cores.saturating_add(1);
        }
    }

    pub(super) fn report(&mut self) {
        let total = self.yields.saturating_add(self.cores);
        // The first ordinary callback after capture starts proves activation.
        // Later reports batch successes so yield loops do not flood the trace.
        if total == self.reported
            || (self.reported != 0 && total.saturating_sub(self.reported) < 1024)
            || !platform::frame_trace::event_enabled("guest_integer_lease_services")
        {
            return;
        }
        let thread = active::with_rest(|rest| rest.thread);
        platform::frame_trace::event(
            "guest_integer_lease_services",
            format_args!(
                "guest={} total={} yield_success={} core_success={} since_previous={}",
                thread.raw(),
                total,
                self.yields,
                self.cores,
                total.saturating_sub(self.reported)
            ),
        );
        self.reported = total;
    }
}
