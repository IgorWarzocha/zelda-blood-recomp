//! Evaluate guest render eligibility before acquiring target write ownership.
use super::{Error, Executor, Runtime};
use crate::record::{CounterCompare, RenderCondition};

impl Executor {
    fn admit_render_predicate(
        &mut self,
        runtime: &Runtime,
        first: u64,
        second: u64,
    ) -> Result<bool, Error> {
        if !self.replay_can_retry(runtime)
            || !runtime.native_gpu_guard_active()
            || runtime.frame_dump.is_some()
        {
            self.materialize_texture_address(runtime, first, 24)?;
            return Ok(false);
        }

        let mut operands = runtime.gpu_spans(first, 8)?;
        operands.extend(runtime.gpu_spans(second, 8)?);
        // The renderer loan excludes new GPU writers across this admission
        // and the operand reads. Concurrent completion already owns registered
        // publications; those dependencies outlive their actual canonical stores.
        self.canonical_texture_words(runtime, &operands)?;
        Ok(true)
    }

    pub(super) fn graphics_render_gate(
        &mut self,
        runtime: &Runtime,
        enabled: bool,
        condition: Option<RenderCondition>,
    ) -> Result<bool, Error> {
        if let Some(condition) = condition.filter(|_| enabled) {
            let address = condition.address.value();
            let second = address.checked_add(16).ok_or(Error::Argument)?;
            let exact = self.admit_render_predicate(runtime, address, second)?;
            let read = |address| -> Result<u64, Error> {
                let bytes = runtime.gpu_read(address, 8)?;
                Ok(u64::from_le_bytes(
                    bytes.try_into().map_err(|_| Error::Argument)?,
                ))
            };
            // These are ordered reads, not a single atomic counter-pair
            // snapshot against unrelated native CPU stores.
            let (a, b) = (read(address)?, read(second)?);
            let admitted = match condition.compare {
                CounterCompare::Equal => a == b,
                CounterCompare::NotEqual => a != b,
            };
            if exact && platform::frame_trace::active() {
                use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
                static RESULTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
                let count = RESULTS[usize::from(admitted)].fetch_add(1, Relaxed) + 1;
                if count.is_power_of_two() {
                    eprintln!(
                        "nvn: exact render predicate command={:?} admitted={admitted} count={count}; two canonical words consumed, no PTE release",
                        self.command_cursor,
                    );
                }
            }
            return Ok(admitted);
        }
        Ok(enabled)
    }

    pub(super) fn attachment_render_gate(&mut self, runtime: &Runtime) -> Result<bool, Error> {
        let state = &self.graphics.snapshot;
        self.graphics_render_gate(runtime, state.render, state.condition)
    }
}
