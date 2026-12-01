//! The negotiated entry borrows an original SDK recorder under the live grant.
use crate::active;
use compiled_guest::{HostCallSlot, RecorderReceipt, RecorderResult, RecorderService};
use std::time::{Duration, Instant};

fn remaining(callbacks: &super::Callbacks, at: Instant) -> u64 {
    let host = callbacks
        .covered_until
        .saturating_duration_since(at)
        .as_nanos()
        .min(u128::from(super::GRANT_NS)) as u64;
    if host == 0 {
        return 0;
    }
    let now = callbacks.workers.now_at(at);
    active::with_rest(|rest| {
        if rest.error.is_some() || !callbacks.workers.integer_service_ready(now) {
            return 0;
        }
        rest.dispatch_lease
            .as_ref()
            .map_or(0, |lease| lease.remaining(now))
            .min(host)
    })
}

pub(super) fn service(slots: &[HostCallSlot]) -> RecorderService {
    unsafe extern "C" fn invoke(
        context: *mut std::ffi::c_void,
        cpu: *mut cpu::Cpu,
        slot: HostCallSlot,
    ) -> RecorderReceipt {
        // SAFETY: only Callbacks supplies this provider. The negotiated island
        // lends its live published Cpu and refreshes the Host pointer on rebind.
        let callbacks = unsafe { &mut *context.cast::<super::Callbacks>() };
        let cpu = unsafe { &mut *cpu };
        let at = callbacks.cached_now();
        if remaining(callbacks, at) == 0 {
            callbacks.clock_stride = 0;
            return RecorderReceipt::default();
        }
        if unsafe { callbacks.recorder.record(slot, cpu) }.is_err() {
            return RecorderReceipt::default();
        }
        let remaining_ns = remaining(callbacks, at);
        let result = if remaining_ns == 0 {
            callbacks.clock_stride = 0;
            RecorderResult::Checkpoint
        } else {
            // A newly narrowed owner/timer deadline also narrows the host memo.
            // The bridge anchors the receipt earlier and clips its old grant.
            callbacks.covered_until = callbacks
                .covered_until
                .min(at + Duration::from_nanos(remaining_ns));
            if remaining_ns <= 24_000 {
                callbacks.clock_stride = 0;
            }
            RecorderResult::Completed
        };
        RecorderReceipt {
            remaining_ns,
            result: result as u32,
            reserved: 0,
        }
    }
    // SAFETY: the success chain contains integer-only argument/state writes,
    // existing call accounting and nonblocking try-lock/unlock. It cannot
    // allocate, release retained graphs, read guest memory or enter a callback.
    // Both grant checks consume the receiving worker's original lease. A late
    // revocation returns the completed status and never replays the operation.
    // Callbacks retains the immutable row and payload owners throughout enter.
    unsafe { RecorderService::new(slots, invoke) }
}
