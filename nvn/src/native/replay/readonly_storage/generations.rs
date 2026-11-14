//! Historical object inputs are independent of compiler-derived access windows.
use super::*;

impl Executor {
    pub(in crate::native::replay) fn materialize_queued_cpu_generation(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<bool, Error> {
        for missing in self.queued_missing_cpu_ranges(runtime, range)? {
            // This path never falls back to a current-RAM observation. CPU
            // generations and actual ordered GPU owners must cover every byte.
            runtime.capture_queued_cpu_generation(missing)?;
        }
        self.queued_candidate_available(runtime, range)
    }
}
