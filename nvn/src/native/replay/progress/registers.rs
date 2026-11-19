//! Pure register runs have no suspendable consumers or physical operations.
use super::*;

impl Executor {
    pub(super) fn replay_register_run(
        &mut self,
        queue: u64,
        sequence: u64,
        last: usize,
        operation: &'static str,
        registers: &crate::recording::Registers,
    ) {
        let _timing = super::super::phase_profile::Span::begin("replay-command", "register-run");
        self.apply_registers(registers);
        self.command_cursor = Some((queue, sequence, last));
        self.producer_command = Some(crate::native::provenance::Command {
            queue,
            submission: sequence,
            cursor: last,
            operation,
            parameters: None,
        });
        self.producer_compute_key = None;
        self.producer_native_sources.clear();
        self.producer_native_pipeline = None;
    }
}
