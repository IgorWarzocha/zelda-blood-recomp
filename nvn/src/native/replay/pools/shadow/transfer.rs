//! Transfer unpublished native bytes without acknowledging CPU stores.
use super::*;

impl Shadow {
    pub(in crate::native::replay) fn transferable(
        &self,
        offset: u64,
        size: u64,
        texels: &[Range<usize>],
    ) -> Result<bool, Error> {
        let range = self.range(offset, size)?;
        if texels
            .iter()
            .any(|r| r.start < range.start || r.end > range.end || r.start >= r.end)
            || texels.windows(2).any(|r| r[0].end > r[1].start)
        {
            return Err(Error::Argument);
        }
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
        // An allocation may retain GPU writers in padding after every texel
        // was transferred. Importing on those writers would dirty the image
        // again on each replay without consuming any new image bytes.
        if !state.writers.iter().any(|w| {
            let first = texels.partition_point(|r| r.end <= w.range.start);
            texels.get(first).is_some_and(|r| r.start < w.range.end)
        }) {
            static PADDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let count = PADDING.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: buffer-to-image padding-only writers skipped={count} pool={} offset={offset} bytes={size} texel_ranges={}; original buffer writers retained, no image generation created",
                    self.span.serial,
                    texels.len()
                );
            }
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
        state.writer_index.invalidate();
        Self::remove_input_ranges(&mut state, ranges);
        // The transfer reads this native version in the body. A later CPU
        // prologue must not overwrite it after its old writer was retired.
        state.gpu_inputs.extend(transferred);
        Ok(())
    }
}
