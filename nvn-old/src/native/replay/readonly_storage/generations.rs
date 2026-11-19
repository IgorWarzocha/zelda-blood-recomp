//! Historical object inputs are independent of compiler-derived access windows.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay) fn materialize_queued_cpu_generation(
        &self,
        runtime: &DeviceSession,
        range: Range,
    ) -> Result<bool, Error> {
        // This path never falls back to a current-RAM observation. CPU
        // generations and actual ordered GPU owners must cover every byte.
        self.complete_queued_input_range(runtime, range, |missing| {
            runtime.capture_queued_cpu_generation(missing)
        })
    }
}
