//! Observe the existing suspension owner without changing clear admission.
use crate::native::{Error, ReplayEpoch, replay::Executor};

impl Executor {
    pub(in crate::native::replay) fn observe_clear_dependency(
        &self,
        reason: &'static str,
        owner: Option<u64>,
        awaited: ReplayEpoch,
        producer: Option<ReplayEpoch>,
    ) {
        if !platform::frame_trace::event_enabled("clear_dependency") {
            return;
        }
        let Some(command) = self.producer_command.filter(|c| c.operation == "CLEAR_TEX") else {
            return;
        };
        platform::frame_trace::event(
            "clear_dependency",
            format_args!(
                "command={:?} operation={} reason={reason} owner_serial={owner:?} awaited_epoch={} producer_epoch={:?}",
                self.command_cursor,
                command.operation,
                awaited.0,
                producer.map(|epoch| epoch.0)
            ),
        );
    }

    pub(in crate::native::replay) fn clear_dependency_error(
        &self,
        reason: &'static str,
        owner: u64,
        error: Error,
    ) -> Error {
        if platform::frame_trace::event_enabled("clear_dependency") {
            if let Some(epoch) = error.replay_dependency() {
                self.observe_clear_dependency(reason, Some(owner), epoch, None);
            }
        }
        error
    }
}
