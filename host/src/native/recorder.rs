//! The negotiated entry borrows an original SDK recorder under the live grant.
use crate::{active, graphics::native_backend::recorder_service::Decline};
use compiled_guest::{RecorderReceipt, RecorderResult, RecorderService};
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

pub(super) fn service() -> RecorderService {
    unsafe extern "C" fn invoke(
        context: *mut std::ffi::c_void,
        cpu: *mut cpu::Cpu,
        address: u64,
    ) -> RecorderReceipt {
        // SAFETY: only Callbacks supplies this provider. The negotiated island
        // lends its live published Cpu and refreshes the Host pointer on rebind.
        let callbacks = unsafe { &mut *context.cast::<super::Callbacks>() };
        let cpu = unsafe { &mut *cpu };
        callbacks.recorder_services.attempts =
            callbacks.recorder_services.attempts.saturating_add(1);
        let Some(bound) = callbacks.recorder.operation(address) else {
            return RecorderReceipt::default();
        };
        callbacks.recorder_services.eligible =
            callbacks.recorder_services.eligible.saturating_add(1);
        if remaining(callbacks, Instant::now()) == 0 {
            callbacks.recorder_services.lease = callbacks.recorder_services.lease.saturating_add(1);
            return RecorderReceipt::default();
        }
        if let Err(decline) = callbacks.recorder.record(bound, cpu) {
            callbacks.recorder_services.decline(decline);
            return RecorderReceipt::default();
        }
        callbacks.recorder_services.completed =
            callbacks.recorder_services.completed.saturating_add(1);
        let at = Instant::now();
        let remaining_ns = remaining(callbacks, at);
        let result = if remaining_ns == 0 {
            callbacks.recorder_services.post_checkpoint = callbacks
                .recorder_services
                .post_checkpoint
                .saturating_add(1);
            RecorderResult::Checkpoint
        } else {
            // A newly narrowed owner/timer deadline also narrows the host memo.
            // C anchors the receipt earlier and takes min with its old grant.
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
    unsafe { RecorderService::new(invoke) }
}

/// These are receiving-Host counters, not atomics. Emit only in the ordinary
/// callback after C restores host fenv. Attempts exclude due checkpoint calls.
#[derive(Default)]
pub(super) struct Pending {
    attempts: u64,
    eligible: u64,
    completed: u64,
    post_checkpoint: u64,
    lease: u64,
    contended: u64,
    retired: u64,
    capacity: u64,
    arguments: u64,
    shared: u64,
    reported: u64,
}

impl Pending {
    fn decline(&mut self, why: Decline) {
        let count = match why {
            Decline::Contended => &mut self.contended,
            Decline::Retired => &mut self.retired,
            Decline::Capacity => &mut self.capacity,
            Decline::Arguments => &mut self.arguments,
            Decline::Shared => &mut self.shared,
        };
        *count = count.saturating_add(1);
    }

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
                "guest={} owner={owner} attempts={} eligible={} completed={} post_checkpoint={} lease_declines={} contended={} retired={} capacity={} arguments={} shared={} since_previous={}",
                thread.raw(),
                self.attempts,
                self.eligible,
                self.completed,
                self.post_checkpoint,
                self.lease,
                self.contended,
                self.retired,
                self.capacity,
                self.arguments,
                self.shared,
                self.attempts.saturating_sub(self.reported),
            ),
        );
        self.reported = self.attempts;
    }
}
