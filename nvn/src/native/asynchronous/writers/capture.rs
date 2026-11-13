//! Exact capture authority includes owners retained beyond canonical epochs.
use super::*;
use crate::native::replay::pools::BufferOwner;

impl Runtime {
    pub(in crate::native) fn register_buffer_owner(&self, owner: BufferOwner) -> Result<(), Error> {
        let mut owners = self
            .asynchronous
            .writers
            .buffer_owners
            .lock()
            .map_err(|_| poisoned())?;
        owners.retain(BufferOwner::alive);
        owners.push(owner);
        Ok(())
    }

    pub(in crate::native::asynchronous) fn pointer_capture_cpu_owned(
        &self,
        spans: &[Span],
    ) -> Result<bool, Error> {
        let ranges: Vec<_> = spans
            .iter()
            .filter_map(|span| {
                span.cpu_address
                    .map(|base| (base, base.saturating_add(span.size)))
            })
            .collect();
        {
            let state = self.asynchronous.writers.lock()?;
            state.healthy()?;
            if state
                .intervals
                .latest(ranges.iter().copied(), None)
                .is_some()
                || state
                    .publications
                    .latest(ranges.iter().copied(), None)
                    .is_some()
                || state
                    .resident_textures
                    .values()
                    .any(|&image| ranges.iter().any(|&range| overlaps(range, image)))
            {
                return Ok(false);
            }
        }
        // Shadow publication can acquire coordinator metadata. Never hold
        // either coordinator lock while consulting its retained owners.
        let owners = self
            .asynchronous
            .writers
            .buffer_owners
            .lock()
            .map_err(|_| poisoned())?
            .clone();
        for owner in owners {
            if owner.owns(spans)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
