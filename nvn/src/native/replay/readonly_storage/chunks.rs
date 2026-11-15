//! Copy-only immutable sources share unchanged chunks across queued generations.
use super::*;
use std::{collections::hash_map::DefaultHasher, hash::Hasher, sync::Arc};
mod cache;
pub(super) use cache::Chunks;

pub(super) const CHUNK: usize = 1024 * 1024;

impl Executor {
    /// Small ranges keep direct staging; large immutable sources share this
    /// cache without changing destination initialization or source authority.
    pub(in crate::native::replay) fn copy_immutable_source(
        &mut self,
        destination: u64,
        destination_offset: u64,
        capture: &Arc<Vec<u8>>,
        offset: usize,
        size: usize,
    ) -> Result<bool, Error> {
        if size <= CHUNK {
            return Ok(false);
        }
        let mut retired = Vec::new();
        let pieces = self
            .immutable_source_chunks(capture, offset, size, &mut retired)?
            .into_iter()
            .map(|(relative, buffer, source_offset, size)| {
                Ok((
                    buffer,
                    source_offset,
                    destination_offset
                        .checked_add(relative)
                        .ok_or(Error::Argument)?,
                    size,
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        self.gpu
            .copy_buffer_pack(destination, &pieces, true)
            .map_err(Error::Renderer)?;
        // Eviction removes cache ownership, not this copy's physical reads.
        // Failed recording keeps the renderer-owned buffers for teardown.
        for buffer in retired {
            self.gpu.destroy_buffer(buffer).map_err(Error::Renderer)?;
        }
        Ok(true)
    }

    /// (relative destination offset, immutable source ID, source offset, size).
    pub(in crate::native::replay) fn queued_source_chunks(
        &mut self,
        part: &CapturedInputPart,
        transients: &mut Vec<u64>,
    ) -> Result<Vec<(u64, u64, u64, u64)>, Error> {
        let size =
            usize::try_from(part.output.end - part.output.start).map_err(|_| Error::Argument)?;
        self.immutable_source_chunks(&part.bytes, part.offset, size, transients)
    }

    /// Private captured bytes only; callers retain their original authority
    /// and copy just the returned exact interval into their own destination.
    pub(in crate::native::replay) fn immutable_source_chunks(
        &mut self,
        capture: &Arc<Vec<u8>>,
        offset: usize,
        size: usize,
        transients: &mut Vec<u64>,
    ) -> Result<Vec<(u64, u64, u64, u64)>, Error> {
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= capture.len())
            .ok_or(Error::Argument)?;
        // Retain one admitted working capture's chunks, rather than allocating
        // another full-size snapshot when one page or its Arc identity changes.
        let coverage = end
            .div_ceil(CHUNK)
            .checked_mul(CHUNK)
            .and_then(|end| end.checked_sub(offset / CHUNK * CHUNK))
            .ok_or(Error::Argument)?;
        self.readonly_storage.chunks.budget = self.readonly_storage.chunks.budget.max(coverage);
        let mut copies = Vec::new();
        for start in (offset / CHUNK * CHUNK..end).step_by(CHUNK) {
            let limit = (start + CHUNK).min(capture.len());
            let bytes = &capture[start..limit];
            let buffer = if let Some(buffer) = self.readonly_storage.chunks.source(capture, start) {
                buffer
            } else {
                let mut hash = DefaultHasher::new();
                hash.write(bytes);
                let hash = hash.finish();
                let buffer = if let Some(buffer) = self.readonly_storage.chunks.get(hash, bytes) {
                    buffer
                } else {
                    let buffer = self.id()?;
                    self.gpu
                        .create_snapshot_buffer(buffer, bytes)
                        .map_err(Error::Renderer)?;
                    self.readonly_storage
                        .chunks
                        .insert(hash, bytes, buffer, transients);
                    buffer
                };
                self.readonly_storage
                    .chunks
                    .remember(buffer, capture, start);
                buffer
            };
            let lo = start.max(offset);
            let hi = limit.min(end);
            // Extra chunk bytes are private copied capture data, never an
            // admitted guest span. Copy only this part's authoritative interval.
            copies.push((
                (lo - offset) as u64,
                buffer,
                (lo - start) as u64,
                (hi - lo) as u64,
            ));
        }
        let cache = &self.readonly_storage.chunks;
        let operations = cache.hits + cache.uploads;
        if operations.is_power_of_two() {
            eprintln!(
                "nvn: queued immutable source chunks hits={} uploads={} retained_bytes={} working_capture_bytes={} entries={}; content equality only, destination seeds retained",
                cache.hits,
                cache.uploads,
                cache.bytes,
                cache.budget,
                cache.len()
            );
        }
        Ok(copies)
    }
}
