//! Pure register runs have no suspendable consumers or physical operations.
use super::*;

impl Executor {
    pub(super) fn preview_draw_pair(
        &mut self,
        runtime: &Runtime,
        queue: u64,
        pending: &Pending,
        budget: usize,
    ) {
        if !self.can_plan_draw_pair(runtime, budget) {
            return;
        }
        let mut cursor = pending.cursor + 1;
        if let Some((registers, count, _)) = pending
            .commands
            .register_run(cursor, budget.saturating_sub(2))
        {
            if !self.draw_pair_registers_unchanged(registers) {
                return;
            }
            cursor += count;
        }
        let Some(next) = pending.commands.get(cursor) else {
            return;
        };
        self.draw_stream.preview(
            crate::native::provenance::Command {
                queue,
                submission: pending.sequence,
                cursor,
                operation: next.op().name(),
                parameters: None,
            },
            next,
        );
    }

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
