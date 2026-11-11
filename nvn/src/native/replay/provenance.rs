//! Actual recorded producer identity, not a later currently-bound guess.
use super::*;
use std::sync::Arc;

impl Executor {
    pub(super) fn producer_fact(
        &self,
        runtime: &Runtime,
    ) -> Arc<crate::native::provenance::Producer> {
        Arc::new(crate::native::provenance::Producer {
            command: self.producer_command,
            compute_key: self.producer_compute_key,
            native_sources: self.producer_native_sources.clone(),
            bound_programs: self.graphics.bound_programs(),
            epoch: runtime.active_replay_epoch().ok(),
            recorded: self.gpu.recorded(),
        })
    }
}
