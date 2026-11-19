//! A bounded cross-domain snapshot at an actual guest command boundary.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(super) fn profile_progress(&self, runtime: &DeviceSession, queue: u64, pending: &Pending) {
        let Some(probe) = super::super::phase_profile::snapshot_due() else {
            return;
        };
        let mut queued: Vec<_> = self
            .pending
            .iter()
            .take(8)
            .map(|(&queue, pending)| {
                (
                    queue,
                    pending.sequence,
                    pending.cursor,
                    pending.commands.len(),
                    pending.blocked,
                    match pending.commands.get(pending.cursor) {
                        Some(Body::WaitEvent(wait)) => Some(*wait),
                        _ => None,
                    },
                )
            })
            .collect();
        queued.sort_unstable_by_key(|entry| entry.0);
        let omitted = self.pending.len().saturating_sub(queued.len());
        eprintln!(
            "nvn.replay_progress sample={} elapsed_ms={} wall_ns={} active_queue={queue:#x} submit={} next_cursor={} commands={} next_op={:?} pending=[queue,submit,cursor,commands,blocked_epoch,wait]:{queued:?} pending_omitted={omitted} recorded={:x?} submitted={:x?} observed_physical_complete={} observed_canonical=[completed_epoch,active_epoch,faulted]:{:?} {}; cached observations only, no polling or gameplay acceptance",
            probe.sample,
            probe.elapsed_ms,
            probe.wall_ns,
            pending.sequence,
            pending.cursor,
            pending.commands.len(),
            pending
                .commands
                .get(pending.cursor)
                .map(|command| command.op().name()),
            self.gpu.recorded(),
            self.gpu.submitted(),
            self.gpu.observed_completion_value(),
            runtime.observed_canonical_progress(),
            probe.observations()
        );
    }
}
