//! Recording slices bound host work without waiting for physical completion.
use super::{Body, Error, Executor};

impl Executor {
    pub(super) fn recording_slice_reached(&mut self, commands: usize) -> bool {
        self.workload.observe_submission(self.gpu.submitted());
        commands >= 2048
            || self.pending_readback_bytes() >= 32 * 1024 * 1024
            || self.workload.reached(self.gpu.recorded())
    }

    pub(super) fn note_guest_command(&mut self, command: &Body) {
        // Expanded mesh commands count in their continuation loops, not here.
        if matches!(
            command,
            Body::Draw(_)
                | Body::DrawIdx(_)
                | Body::DrawIdxInd(_)
                | Body::DrawMesh(_)
                | Body::Dispatch(_)
                | Body::DispatchInd(_)
        ) {
            self.note_guest_launch();
        }
    }

    pub(super) fn note_guest_launch(&mut self) {
        self.workload.observe_submission(self.gpu.submitted());
        self.workload.draws = self.workload.draws.saturating_add(1);
    }
}

pub(super) struct Workload {
    limit: u64,
    draw_limit: u64,
    draws: u64,
    submitted: Option<vk::Submitted>,
    yields: u64,
}

impl Workload {
    pub(super) fn from_env() -> Result<Self, Error> {
        let limit = match std::env::var("ZELDA_GPU_RECORDING_OPERATIONS") {
            Ok(value) => value.parse::<u64>().map_err(|_| {
                Error::Unsupported(
                    "ZELDA_GPU_RECORDING_OPERATIONS must be a nonnegative integer".into(),
                )
            })?,
            Err(std::env::VarError::NotPresent) => 2048,
            Err(error) => return Err(Error::Unsupported(error.to_string())),
        };
        let draw_limit = match std::env::var("ZELDA_GPU_SUBMIT_DRAWS") {
            Ok(value) => value.parse::<u64>().map_err(|_| {
                Error::Unsupported("ZELDA_GPU_SUBMIT_DRAWS must be a nonnegative integer".into())
            })?,
            Err(std::env::VarError::NotPresent) => 200,
            Err(error) => return Err(Error::Unsupported(error.to_string())),
        };
        eprintln!(
            "nvn: queue-only recording budget operations={limit} guest_draws_dispatches={draw_limit} (0=disabled), host slice=2048 commands/mesh launches, readback limit=32 MiB; checks after guest commands and individual mesh launches, no completion wait"
        );
        Ok(Self {
            limit,
            draw_limit,
            draws: 0,
            submitted: None,
            yields: 0,
        })
    }

    pub(super) fn observe_submission(&mut self, submitted: Option<vk::Submitted>) {
        // Sealed jobs still share one unaccepted submission. Native upload and
        // readback prefixes can accept it without passing through NVN's flush.
        if self.submitted != submitted {
            self.submitted = submitted;
            self.draws = 0;
        }
    }

    pub(super) fn reached(&mut self, recorded: Option<vk::Recorded>) -> bool {
        let operations = recorded.map_or(0, |recorded| recorded.operations());
        if (self.limit == 0 || operations < self.limit)
            && (self.draw_limit == 0 || self.draws < self.draw_limit)
        {
            return false;
        }
        self.yields += 1;
        if self.yields.is_power_of_two() {
            eprintln!(
                "nvn: recording workload yield count={} actual_operations={} budget={} guest_draws_dispatches={} guest_budget={} body={recorded:x?}; seal/submit only, no physical or canonical completion inferred",
                self.yields, operations, self.limit, self.draws, self.draw_limit
            );
        }
        true
    }
}
