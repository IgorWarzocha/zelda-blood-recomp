//! Evaluate guest render eligibility before acquiring target write ownership.
use super::{Error, Executor, Runtime};
use crate::record::{CounterCompare, RenderCondition};

impl Executor {
    pub(super) fn graphics_render_gate(
        &mut self,
        runtime: &Runtime,
        enabled: bool,
        condition: Option<RenderCondition>,
    ) -> Result<bool, Error> {
        if let Some(condition) = condition.filter(|_| enabled) {
            let address = condition.address.value();
            let second = address.checked_add(16).ok_or(Error::Argument)?;
            // Preserve the existing draw's ordered and resumable counter
            // acquisition. A suspended command has not acquired target writes.
            self.materialize_texture_address(runtime, address, 24)?;
            let read = |address| -> Result<u64, Error> {
                let bytes = runtime.gpu_read(address, 8)?;
                Ok(u64::from_le_bytes(
                    bytes.try_into().map_err(|_| Error::Argument)?,
                ))
            };
            let (a, b) = (read(address)?, read(second)?);
            return Ok(match condition.compare {
                CounterCompare::Equal => a == b,
                CounterCompare::NotEqual => a != b,
            });
        }
        Ok(enabled)
    }

    pub(super) fn attachment_render_gate(&mut self, runtime: &Runtime) -> Result<bool, Error> {
        let state = &self.graphics.snapshot;
        self.graphics_render_gate(runtime, state.render, state.condition)
    }
}
