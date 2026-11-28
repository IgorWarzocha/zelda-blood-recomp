//! The negotiated entry borrows an original SDK recorder under the live grant.
use crate::active;
use compiled_guest::{HostCallSlot, RecorderReceipt, RecorderResult, RecorderService};
use std::time::{Duration, Instant};

mod declines;
use declines::Declines;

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
        if let Some(stats) = &mut callbacks.recorder_services {
            stats.attempts = stats.attempts.saturating_add(1);
        }
        if remaining(callbacks, Instant::now()) == 0 {
            if let Some(stats) = &mut callbacks.recorder_services {
                stats.lease = stats.lease.saturating_add(1);
            }
            return RecorderReceipt::default();
        }
        if let Err(decline) = unsafe { callbacks.recorder.record(slot, cpu) } {
            if let Some(stats) = &mut callbacks.recorder_services {
                stats.declines.note(decline);
            }
            return RecorderReceipt::default();
        }
        let at = Instant::now();
        let remaining_ns = remaining(callbacks, at);
        if let Some(stats) = &mut callbacks.recorder_services {
            stats.completed = stats.completed.saturating_add(1);
            stats.post_checkpoint = stats
                .post_checkpoint
                .saturating_add(u64::from(remaining_ns == 0));
        }
        let result = if remaining_ns == 0 {
            RecorderResult::Checkpoint
        } else {
            // A newly narrowed owner/timer deadline also narrows the host memo.
            // The bridge anchors the receipt earlier and clips its old grant.
            callbacks.covered_until = callbacks
                .covered_until
                .min(at + Duration::from_nanos(remaining_ns));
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

/// These are receiving-Host counters, not atomics. Emit only in the ordinary
/// callback after host FP restore. Attempts count only resolved typed entries
/// with a live bridge grant; due calls still take ordinary dispatch.
#[derive(Default)]
pub(super) struct Pending {
    attempts: u64,
    completed: u64,
    post_checkpoint: u64,
    lease: u64,
    declines: Declines,
    reported: u64,
}

impl Pending {
    pub(super) fn report(&mut self, owner: usize) {
        if self.attempts == self.reported
            || (self.reported != 0 && self.attempts.saturating_sub(self.reported) < 1024)
            || !platform::frame_trace::event_enabled("guest_recorder_services")
        {
            return;
        }
        let thread = active::with_rest(|rest| rest.thread);
        platform::frame_trace::event(
            "guest_recorder_services",
            format_args!(
                "guest={} owner={owner} typed_attempts={} completed={} post_checkpoint={} lease_declines={} {} since_previous={}",
                thread.raw(),
                self.attempts,
                self.completed,
                self.post_checkpoint,
                self.lease,
                self.declines,
                self.attempts.saturating_sub(self.reported),
            ),
        );
        self.reported = self.attempts;
    }
}
