//! Experimental queue-only body budget, checked after complete guest commands.
use super::Error;

pub(super) struct Workload {
    limit: u64,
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
        eprintln!(
            "nvn: experimental queue-only recording budget operations={limit} (0=disabled); checked after complete guest commands, single-command overshoot allowed, no completion wait"
        );
        Ok(Self { limit, yields: 0 })
    }

    pub(super) fn reached(&mut self, recorded: Option<vk::Recorded>) -> bool {
        let Some(recorded) = recorded else {
            return false;
        };
        if self.limit == 0 || recorded.operations() < self.limit {
            return false;
        }
        self.yields += 1;
        if self.yields.is_power_of_two() {
            eprintln!(
                "nvn: recording workload yield count={} actual_operations={} budget={} body={recorded:x?}; seal/submit only, no physical or canonical completion inferred",
                self.yields,
                recorded.operations(),
                self.limit
            );
        }
        true
    }
}
