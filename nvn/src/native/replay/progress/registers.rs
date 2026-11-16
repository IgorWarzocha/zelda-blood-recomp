//! Pure register runs have no suspendable consumers or physical operations.
use super::*;

impl Executor {
    pub(super) fn replay_register_run(
        &mut self,
        queue: u64,
        pending: &mut Pending,
        budget: usize,
    ) -> bool {
        let Some((registers, commands, operation)) =
            pending.commands.register_run(pending.cursor, budget)
        else {
            return false;
        };
        let _timing = super::super::phase_profile::Span::begin("replay-command", "register-run");
        self.apply_registers(registers);
        let last = pending.cursor + commands - 1;
        self.command_cursor = Some((queue, pending.sequence, last));
        self.producer_command = Some(crate::native::provenance::Command {
            queue,
            submission: pending.sequence,
            cursor: last,
            operation,
            parameters: None,
        });
        self.producer_compute_key = None;
        self.producer_native_sources.clear();
        self.producer_native_pipeline = None;
        pending.cursor += commands;
        true
    }
}
