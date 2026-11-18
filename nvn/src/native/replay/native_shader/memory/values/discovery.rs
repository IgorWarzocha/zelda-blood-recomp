//! Discover objects from queued mappings, separately from compiler access bounds.
use super::*;

impl Words<'_> {
    pub(in crate::native::replay::native_shader::memory) fn discovered_range(
        &mut self,
        pointer: u64,
        origin: &n::GlobalRoot,
    ) -> Result<Option<Range>, Error> {
        let stage = self.info.stage.nvn_index();
        let declared = self.executor.ubos[stage]
            .iter()
            .chain(&self.executor.ssbos[stage])
            .copied()
            .filter(|range| {
                pointer
                    .checked_sub(range.address)
                    .is_some_and(|offset| offset < range.size)
            })
            .min_by_key(|range| range.size);
        if let Some(displacement) = &origin.extent.displacement
            && origin.extent.bytes != 0
            && let Some(offsets) = self.displacement_bounds(displacement)?
        {
            let start = pointer.checked_add_signed(offsets.min);
            let end = pointer
                .checked_add_signed(offsets.max)
                .and_then(|last| last.checked_add(u64::from(origin.extent.bytes)));
            let Some((address, end)) = start.zip(end).filter(|(start, end)| start < end) else {
                return Ok(None);
            };
            return self.available_range(
                Range {
                    address,
                    size: end - address,
                },
                true,
            );
        }
        if let Some(pool) = self.runtime.queued_native_pool_range(pointer)? {
            let object = declared.unwrap_or(pool);
            if object
                .address
                .checked_sub(pool.address)
                .and_then(|offset| offset.checked_add(object.size))
                .is_some_and(|end| end <= pool.size)
                && self
                    .generation_attempts
                    .insert((object.address, object.size))
            {
                // Only an unknown access window needs the complete real
                // object generation. A proven tiny leaf above must not first
                // restore its entire containing pool on every queued packet.
                match self
                    .executor
                    .materialize_queued_cpu_generation(self.runtime, object)
                {
                    Ok(_) => {}
                    Err(error) if unavailable_memory(&error) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let range = if let Some(range) = declared {
            range
        } else {
            let Ok(span) = self.runtime.gpu_contiguous(pointer) else {
                return Ok(None);
            };
            Range {
                address: pointer,
                size: span.size,
            }
        };
        // An unknown access window never permits unchanged-current-RAM
        // capture. Only historical CPU generations and real GPU sources count.
        self.available_range(range, false)
    }

    fn available_range(&self, range: Range, allow_unchanged: bool) -> Result<Option<Range>, Error> {
        let Ok(Some(pool)) = self.runtime.probe_gpu_pool(range.address) else {
            return Ok(None);
        };
        if range
            .address
            .checked_sub(pool.base)
            .and_then(|offset| offset.checked_add(range.size))
            .is_none_or(|end| end > pool.size)
        {
            return Ok(None);
        }
        let available = if allow_unchanged {
            self.complete_queued_range(range)
        } else {
            self.executor
                .queued_candidate_available(self.runtime, range)
        };
        match available {
            Ok(available) => Ok(available.then_some(range)),
            Err(error) if unavailable_memory(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) fn complete_queued_range(&self, range: Range) -> Result<bool, Error> {
        for missing in self
            .executor
            .queued_missing_cpu_ranges(self.runtime, range)?
        {
            self.runtime.capture_unchanged_queued_target(missing)?;
        }
        self.executor
            .queued_candidate_available(self.runtime, range)
    }
}
