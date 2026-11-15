//! Copy-only immutable sources share unchanged chunks across queued generations.
use super::*;
use std::{
    collections::{VecDeque, hash_map::DefaultHasher},
    hash::Hasher,
    sync::{Arc, Weak},
};

pub(super) const CHUNK: usize = 1024 * 1024;
const BASE_BYTES: usize = 128 * CHUNK;
const ENTRIES: usize = 4096;

struct Entry {
    hash: u64,
    bytes: Vec<u8>,
    buffer: u64,
    sources: VecDeque<(Weak<Vec<u8>>, usize)>,
}

pub(super) struct Chunks {
    entries: VecDeque<Entry>,
    bytes: usize,
    budget: usize,
    hits: u64,
    uploads: u64,
}

impl Default for Chunks {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            budget: BASE_BYTES,
            hits: 0,
            uploads: 0,
        }
    }
}

impl Chunks {
    fn source(&mut self, bytes: &Arc<Vec<u8>>, offset: usize) -> Option<u64> {
        let index = self.entries.iter().rposition(|entry| {
            entry
                .sources
                .iter()
                .rev()
                .any(|(source, at)| *at == offset && source.as_ptr() == Arc::as_ptr(bytes))
        })?;
        let entry = self.entries.remove(index)?;
        let id = entry.buffer;
        self.entries.push_back(entry);
        self.hits += 1;
        Some(id)
    }

    fn remember(&mut self, buffer: u64, bytes: &Arc<Vec<u8>>, offset: usize) {
        let entry = self
            .entries
            .iter_mut()
            .rev()
            .find(|entry| entry.buffer == buffer)
            .expect("immutable chunk owner retained");
        if entry.sources.len() == 64 {
            entry.sources.pop_front();
        }
        entry.sources.push_back((Arc::downgrade(bytes), offset));
    }

    fn get(&mut self, hash: u64, bytes: &[u8]) -> Option<u64> {
        // The hash only narrows comparison. Equality of every byte, not a
        // digest or CPU mutation claim, proves this immutable source reusable.
        let index = self
            .entries
            .iter()
            .position(|e| e.hash == hash && e.bytes == bytes)?;
        let entry = self.entries.remove(index)?;
        let buffer = entry.buffer;
        self.entries.push_back(entry);
        self.hits += 1;
        Some(buffer)
    }

    fn insert(&mut self, hash: u64, bytes: &[u8], buffer: u64, transients: &mut Vec<u64>) {
        while self.bytes + bytes.len() > self.budget || self.entries.len() >= ENTRIES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= old.bytes.len();
            transients.push(old.buffer);
        }
        self.bytes += bytes.len();
        self.uploads += 1;
        self.entries.push_back(Entry {
            hash,
            bytes: bytes.to_vec(),
            buffer,
            sources: VecDeque::new(),
        });
    }
}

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
                cache.entries.len()
            );
        }
        Ok(copies)
    }
}
