//! Transfer unpublished native bytes without acknowledging CPU stores.
use super::*;

impl Shadow {
    pub(in crate::native::replay) fn transferable(
        &self,
        offset: u64,
        size: u64,
    ) -> Result<bool, Error> {
        let range = self.range(offset, size)?;
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if state
            .publications
            .values()
            .any(|p| p.range.start < range.end && range.start < p.range.end)
        {
            return Ok(false);
        }
        if !state
            .writers
            .iter()
            .any(|w| w.range.start < range.end && range.start < w.range.end)
        {
            return Ok(false);
        }
        if let BackingLease::Guest { memory, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            for (&page, baseline) in &state.pages {
                if page >= range.end || page + baseline.canonical.len() <= range.start {
                    continue;
                }
                if let Some(proof) = &baseline.ownership_proof
                    && !memory
                        .cpu_write_unchanged(proof)
                        .map_err(|_| Error::Argument)?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(in crate::native::replay) fn relinquish_ranges(
        &self,
        ranges: &[Range<usize>],
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut writers = Vec::new();
        let mut transferred = Vec::new();
        for writer in std::mem::take(&mut state.writers) {
            if writer.publication.is_some() {
                writers.push(writer);
                continue;
            }
            for cut in ranges {
                let lo = cut.start.max(writer.range.start);
                let hi = cut.end.min(writer.range.end);
                if lo < hi {
                    transferred.push(lo..hi);
                }
            }
            for range in super::publication::uncovered(writer.range.clone(), ranges) {
                writers.push(Writer {
                    range,
                    ..writer.clone()
                });
            }
        }
        state.writers = writers;
        // The transfer reads this native version in the body. A later CPU
        // prologue must not overwrite it after its old writer was retired.
        state.gpu_inputs.extend(transferred);
        Ok(())
    }
}
