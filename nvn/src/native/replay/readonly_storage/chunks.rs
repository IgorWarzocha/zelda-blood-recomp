//! Immutable physical sources share unchanged chunks across queued generations.
use super::*;
use std::sync::Arc;
mod cache;
mod content;
mod source;
mod window;
pub(super) use cache::Chunks;
pub(super) use source::Bytes;
use window::Copies;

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
            .immutable_source_chunks(capture, offset, size, &mut retired)
            .and_then(|pieces| {
                pieces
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
                    .collect::<Result<Vec<_>, Error>>()
            });
        let operation = &mut self.readonly_storage.operation;
        if operation.active {
            // This cache also supplies direct shader BDA inputs. A nested
            // texture upload can evict an already prepared stage's buffer;
            // its earlier copy prefix cannot own that stage's later draw use.
            // Transfer even on failure into the enclosing operation's teardown.
            retired.retain(|buffer| {
                if operation.bindings.contains(buffer) {
                    operation.retired.push(*buffer);
                    false
                } else {
                    true
                }
            });
        }
        let pieces = pieces?;
        self.gpu
            .copy_buffer_pack(destination, &pieces, true)
            .map_err(Error::Renderer)?;
        // Outside native preparation this copy is the final known consumer.
        // Failed recording keeps renderer-owned buffers for ordinary teardown.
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
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= capture.len())
            .ok_or(Error::Argument)?;
        if size == 0 {
            return Ok(Copies::empty());
        }
        // Retain one admitted working capture's chunks, rather than allocating
        // another full-size snapshot when one page or its Arc identity changes.
        let first = offset / CHUNK;
        let last = end.div_ceil(CHUNK);
        let coverage = (last - first).checked_mul(CHUNK).ok_or(Error::Argument)?;
        self.readonly_storage.chunks.budget = self.readonly_storage.chunks.budget.max(coverage);
        let cache = &self.readonly_storage.chunks;
        if cache.window.covers(capture, first, last, cache.generation) {
            let cache = &mut self.readonly_storage.chunks;
            cache.hits += (last - first) as u64;
            cache.window_hits += 1;
            cache.window_chunks += (last - first) as u64;
        } else if let Some(buffers) =
            self.prepare_source_chunk_window(capture, first, last, transients)?
        {
            report(&self.readonly_storage.chunks);
            return Ok(Copies::owned(buffers, first, offset, end));
        }
        report(&self.readonly_storage.chunks);
        Ok(self.readonly_storage.chunks.window.copies(offset, end))
    }

    fn prepare_source_chunk_window(
        &mut self,
        capture: &Arc<Vec<u8>>,
        first: usize,
        last: usize,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Vec<u64>>, Error> {
        let generation = self.readonly_storage.chunks.generation;
        let mut buffers = self.readonly_storage.chunks.window.take();
        buffers.reserve(last - first);
        for chunk in first..last {
            let start = chunk * CHUNK;
            buffers.push(self.prepare_source_chunk(capture.into(), start, false, transients)?);
        }
        if buffers.len() > cache::ENTRIES {
            // An oversized admitted operation still copies every exact piece,
            // but its temporary ID table does not become retained metadata.
            return Ok(Some(buffers));
        }
        self.readonly_storage
            .chunks
            .window
            .remember(capture, first, generation, buffers);
        Ok(None)
    }

    pub(super) fn prepare_source_chunk(
        &mut self,
        capture: Bytes<'_>,
        start: usize,
        direct: bool,
        transients: &mut Vec<u64>,
    ) -> Result<u64, Error> {
        if direct && let Some(buffer) = self.readonly_storage.chunks.last_direct(capture, start) {
            let bytes = capture.bytes().len().saturating_sub(start).min(CHUNK);
            self.readonly_storage
                .chunks
                .host_binding(capture, bytes, false);
            report(&self.readonly_storage.chunks);
            return Ok(buffer);
        }
        let limit = start.saturating_add(CHUNK).min(capture.bytes().len());
        let bytes = capture
            .bytes()
            .get(start..limit)
            .filter(|s| !s.is_empty())
            .ok_or(Error::Argument)?;
        let mut uploaded = false;
        let primary = if let Some(buffer) = self.readonly_storage.chunks.source(capture, start) {
            buffer
        } else {
            let (key, cached) = self.readonly_storage.chunks.lookup(&self.gpu, bytes)?;
            let buffer = if let Some(buffer) = cached {
                buffer
            } else {
                let buffer = self.id()?;
                let mapped = !direct
                    && self
                        .gpu
                        .create_cached_copy_source(buffer, bytes)
                        .map_err(Error::Renderer)?;
                if !mapped {
                    self.gpu
                        .create_snapshot_buffer(buffer, bytes)
                        .map_err(Error::Renderer)?;
                }
                uploaded = true;
                let original = if mapped {
                    cache::Original::Mapped(bytes.len())
                } else {
                    cache::Original::Owned(capture.retain(start..limit))
                };
                if let Err(error) = self
                    .readonly_storage
                    .chunks
                    .insert(&self.gpu, key, original, buffer, transients)
                {
                    transients.push(buffer);
                    return Err(error);
                }
                buffer
            };
            self.readonly_storage
                .chunks
                .remember(buffer, capture, start);
            buffer
        };
        if !direct {
            return Ok(primary);
        }
        let buffer = if let Some(buffer) = self.readonly_storage.chunks.direct(primary) {
            buffer
        } else {
            // Only real BDA consumers pay for device-local residency. Use the
            // current equal immutable bytes rather than CPU reads from VRAM.
            let buffer = self.id()?;
            self.gpu
                .create_snapshot_buffer(buffer, bytes)
                .map_err(Error::Renderer)?;
            uploaded = true;
            self.readonly_storage
                .chunks
                .remember_direct(primary, buffer);
            buffer
        };
        self.readonly_storage
            .chunks
            .remember_direct_window(capture, start, buffer);
        self.readonly_storage
            .chunks
            .host_binding(capture, bytes.len(), uploaded);
        report(&self.readonly_storage.chunks);
        Ok(buffer)
    }
}

fn report(cache: &cache::Chunks) {
    let operations = cache.hits + cache.uploads;
    if operations.is_power_of_two() {
        eprintln!(
            "nvn: queued immutable source chunks hits={} uploads={} retained_bytes={} working_capture_bytes={} entries={} window_hits={} window_chunk_lookups_avoided={} mapped_copy_source_bytes={} direct_snapshot_bytes={} host_bank_bindings={} host_bank_reuses={} host_bank_reused_bytes={}; content equality only, exact source intervals and caller-owned authority retained",
            cache.hits,
            cache.uploads,
            cache.bytes,
            cache.budget,
            cache.len(),
            cache.window_hits,
            cache.window_chunks,
            cache.mapped_upload_bytes,
            cache.direct_upload_bytes,
            cache.host_bindings,
            cache.host_reuses,
            cache.host_reused_bytes,
        );
    }
}
