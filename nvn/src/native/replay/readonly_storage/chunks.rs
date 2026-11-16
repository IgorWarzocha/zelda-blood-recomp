//! Immutable physical sources share unchanged chunks across queued generations.
use super::*;
use std::sync::Arc;
mod cache;
mod content;
mod window;
pub(super) use cache::Chunks;
use window::Copies;

pub(super) const CHUNK: usize = 1024 * 1024;
pub(super) const BINDING_CHUNK: usize = 64 * 1024;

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
    ) -> Result<Copies<'_>, Error> {
        let size =
            usize::try_from(part.output.end - part.output.start).map_err(|_| Error::Argument)?;
        self.immutable_source_chunks(&part.bytes, part.offset, size, transients)
    }

    /// Private captured bytes only. Callers separately retain source authority
    /// and use only the exact returned interval, whether copying or binding it.
    pub(in crate::native::replay) fn immutable_source_chunks(
        &mut self,
        capture: &Arc<Vec<u8>>,
        offset: usize,
        size: usize,
        transients: &mut Vec<u64>,
    ) -> Result<Copies<'_>, Error> {
        self.immutable_source_window(capture, offset, size, CHUNK, transients)
    }

    pub(super) fn immutable_source_window(
        &mut self,
        capture: &Arc<Vec<u8>>,
        offset: usize,
        size: usize,
        chunk_bytes: usize,
        transients: &mut Vec<u64>,
    ) -> Result<Copies<'_>, Error> {
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= capture.len())
            .ok_or(Error::Argument)?;
        if size == 0 {
            return Ok(Copies::empty());
        }
        // Retain one admitted working capture's chunks, rather than allocating
        // another full-size snapshot when one page or its Arc identity changes.
        let first = offset / chunk_bytes;
        let last = end.div_ceil(chunk_bytes);
        let coverage = (last - first)
            .checked_mul(chunk_bytes)
            .ok_or(Error::Argument)?;
        self.readonly_storage.chunks.budget = self.readonly_storage.chunks.budget.max(coverage);
        self.readonly_storage.chunks.small_windows += u64::from(chunk_bytes == BINDING_CHUNK);
        let cache = &self.readonly_storage.chunks;
        if cache
            .window
            .covers(capture, first, last, chunk_bytes, cache.generation)
        {
            let cache = &mut self.readonly_storage.chunks;
            cache.hits += (last - first) as u64;
            cache.window_hits += 1;
            cache.window_chunks += (last - first) as u64;
        } else if let Some(buffers) =
            self.prepare_source_chunk_window(capture, first, last, chunk_bytes, transients)?
        {
            report(&self.readonly_storage.chunks);
            return Ok(Copies::owned(buffers, first, offset, end, chunk_bytes));
        }
        report(&self.readonly_storage.chunks);
        Ok(self.readonly_storage.chunks.window.copies(offset, end))
    }

    fn prepare_source_chunk_window(
        &mut self,
        capture: &Arc<Vec<u8>>,
        first: usize,
        last: usize,
        chunk_bytes: usize,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Vec<u64>>, Error> {
        let generation = self.readonly_storage.chunks.generation;
        let mut buffers = self.readonly_storage.chunks.window.take();
        buffers.reserve(last - first);
        for chunk in first..last {
            let start = chunk * chunk_bytes;
            let limit = start.saturating_add(chunk_bytes).min(capture.len());
            let bytes = &capture[start..limit];
            let buffer = if let Some(buffer) =
                self.readonly_storage
                    .chunks
                    .source(capture, start, bytes.len())
            {
                buffer
            } else {
                let (key, cached) = self.readonly_storage.chunks.lookup(bytes);
                let buffer = if let Some(buffer) = cached {
                    buffer
                } else {
                    let buffer = self.id()?;
                    self.gpu
                        .create_snapshot_buffer(buffer, bytes)
                        .map_err(Error::Renderer)?;
                    self.readonly_storage
                        .chunks
                        .insert(key, bytes, buffer, transients);
                    buffer
                };
                self.readonly_storage
                    .chunks
                    .remember(buffer, capture, start, bytes.len());
                buffer
            };
            buffers.push(buffer);
        }
        if buffers.len() > cache::ENTRIES {
            // An oversized admitted operation still copies every exact piece,
            // but its temporary ID table does not become retained metadata.
            return Ok(Some(buffers));
        }
        self.readonly_storage.chunks.window.remember(
            capture,
            first,
            chunk_bytes,
            generation,
            buffers,
        );
        Ok(None)
    }
}

fn report(cache: &cache::Chunks) {
    let operations = cache.hits + cache.uploads;
    if operations.is_power_of_two() {
        eprintln!(
            "nvn: queued immutable source chunks hits={} uploads={} uploaded_bytes={} retained_bytes={} working_capture_bytes={} entries={} window_hits={} window_chunk_lookups_avoided={} binding_64k_windows={}; content equality only, exact source intervals and caller-owned authority retained",
            cache.hits,
            cache.uploads,
            cache.uploaded_bytes,
            cache.bytes,
            cache.budget,
            cache.len(),
            cache.window_hits,
            cache.window_chunks,
            cache.small_windows,
        );
    }
}
