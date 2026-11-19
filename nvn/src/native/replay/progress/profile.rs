//! A bounded cross-domain snapshot at an actual guest command boundary.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(super) fn profile_progress(
        &self,
        runtime: &DeviceSession,
        queue: u64,
        sequence: u64,
        pending: &Invocation,
    ) {
        let Some(probe) = super::super::phase_profile::snapshot_due() else {
            return;
        };
        eprintln!(
            "nvn.replay_progress sample={} elapsed_ms={} wall_ns={} active_queue={queue:#x} submit={} next_cursor={} commands={} next_op={:?} recorded={:x?} submitted={:x?} observed_physical_complete={} observed_canonical=[completed_epoch,active_epoch,faulted]:{:?} {}; cached observations only, no polling or gameplay acceptance",
            probe.sample,
            probe.elapsed_ms,
            probe.wall_ns,
            sequence,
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
