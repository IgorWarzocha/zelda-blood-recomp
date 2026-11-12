//! Optional candidate capture is distinct from executed descriptor admission.
use super::*;
use crate::native::{replay::Range, virtual_pool::Span};
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

const SOURCE_BYTES: usize = 128 * 1024 * 1024;
const SOURCE_ENTRIES: usize = 2048;

struct Source {
    key: (u64, u64, u64),
    bytes: SourceBytes,
    stamp: ::memory::CpuWriteStamp,
    version: u64,
    cpu_changed: Vec<std::ops::Range<usize>>,
}

impl Source {
    fn retained_len(&self) -> usize {
        self.bytes.retained_len()
            + self.cpu_changed.len() * std::mem::size_of::<std::ops::Range<usize>>()
    }
}

enum SourceBytes {
    Retained(Arc<Vec<u8>>),
    Queued(Weak<Vec<u8>>),
}

impl SourceBytes {
    fn get(&self) -> Option<Arc<Vec<u8>>> {
        match self {
            Self::Retained(bytes) => Some(bytes.clone()),
            Self::Queued(bytes) => bytes.upgrade(),
        }
    }

    fn retained_len(&self) -> usize {
        match self {
            Self::Retained(bytes) => bytes.len(),
            Self::Queued(_) => 0,
        }
    }
}

#[derive(Default)]
pub(in crate::native::asynchronous) struct Sources {
    entries: VecDeque<Source>,
    bytes: usize,
    reads: u64,
    hits: u64,
}

pub(super) fn missing_memory(error: &Error) -> bool {
    match error {
        Error::Memory { .. } => true,
        Error::Context { source, .. } => missing_memory(source),
        _ => false,
    }
}

pub(super) fn unavailable_fixed_input(error: &Error) -> bool {
    match error {
        Error::Memory { .. } | Error::Argument => true,
        Error::Context { source, .. } => unavailable_fixed_input(source),
        _ => false,
    }
}

impl Runtime {
    /// An absent candidate may be an unused binding or shader alternative.
    /// Retain its queue-time failure for real use, including later remapping.
    pub(in crate::native) fn captured_storage_failure(
        &self,
        range: Range,
    ) -> Result<Option<Error>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(packet) = &visibility.active else {
            return Ok(None);
        };
        Ok(packet.missing_storage.iter().find_map(|(missing, error)| {
            (missing.address == range.address
                && (range.size == 0 || missing.size == 0 || missing.size == range.size))
                .then(|| error.clone())
        }))
    }

    /// Reuse only proven unchanged native CPU bytes at the same live physical
    /// backing and exact canonical publication version. A pending GPU producer
    /// changes GPU ownership, not these still-canonical CPU bytes.
    pub(in crate::native::asynchronous) fn capture_storage_source(
        &mut self,
        span: Span,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<
        (
            Arc<Vec<u8>>,
            Vec<std::ops::Range<usize>>,
            u64,
            Option<CpuProof>,
        ),
        Error,
    > {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("cpu-input-capture", "source-proof");
        timing.resource(span.serial, span.size);
        let key = (span.serial, span.offset, span.size);
        let address = span.cpu_address.ok_or(Error::Argument)?;
        let version = self.canonical_source_version(span.serial, span.offset, span.size)?;
        let old = self
            .asynchronous
            .storage_sources
            .entries
            .iter()
            .position(|s| s.key == key)
            .and_then(|i| self.asynchronous.storage_sources.entries.remove(i));
        let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
        let mut previous = None;
        if let Some(old) = old {
            self.asynchronous.storage_sources.bytes -= old.retained_len();
            let previous_bytes = old.bytes.get();
            if previous_bytes.is_some()
                && old.version == version
                && memory
                    .cpu_write_unchanged_observed(&old.stamp, observation)
                    .map_err(|e| {
                        Error::Unsupported(format!("queued storage source observation: {e:?}"))
                    })?
            {
                let bytes = previous_bytes.ok_or(Error::Argument)?;
                let changed = old.cpu_changed.clone();
                let proof = CpuProof {
                    address,
                    stamp: old.stamp.clone(),
                };
                let sources = &mut self.asynchronous.storage_sources;
                sources.bytes += old.retained_len();
                sources.entries.push_back(old);
                sources.hits += 1;
                if sources.hits.is_power_of_two() {
                    eprintln!(
                        "nvn: queued storage immutable_source_hits={} source_reads={} latest_bytes={}",
                        sources.hits, sources.reads, span.size
                    );
                }
                return Ok((bytes, changed, version, Some(proof)));
            }
            if old.version == version {
                previous = previous_bytes.map(|bytes| (bytes, old.cpu_changed));
            }
        }
        let stamp = memory
            .cpu_write_stamp_observed(::memory::GuestAddr::new(address), span.size, observation)
            .map_err(|e| Error::Unsupported(format!("queued storage source stamp: {e:?}")))?;
        drop(memory);
        timing.advance("fresh-canonical-source");
        let bytes = Arc::new(self.gpu_storage_read(
            span.serial,
            span.offset,
            usize::try_from(span.size).map_err(|_| Error::Argument)?,
        )?);
        timing.advance("source-validation-and-delta");
        let stable = if let Some(stamp) = stamp.as_ref() {
            self.memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|e| Error::Unsupported(format!("queued CPU delta observation: {e:?}")))?
        } else {
            false
        };
        let stable = stable
            && self.canonical_source_version(span.serial, span.offset, span.size)? == version;
        if !stable {
            // No mixed-time comparison is permission to overwrite a real GPU
            // owner. The ordinary exact invalidation path remains in force.
            previous = None;
        }
        // A changed native CPU source at the same exact canonical version is not
        // stale canonical output. Keep only its changed byte runs eligible to
        // supersede an older job's broad declared GPU-write footprint.
        let mut changed = Vec::new();
        if let Some((previous, prior_changes)) = previous {
            changed = prior_changes;
            let mut start = None;
            for (i, (&old, &new)) in previous.iter().zip(bytes.iter()).enumerate() {
                if old != new {
                    start.get_or_insert(i);
                } else if let Some(lo) = start.take() {
                    changed.push(lo..i);
                }
            }
            if let Some(lo) = start {
                changed.push(lo..bytes.len());
            }
            changed.sort_unstable_by_key(|r| r.start);
            let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
            for range in changed {
                if let Some(last) = merged.last_mut().filter(|r| range.start <= r.end) {
                    last.end = last.end.max(range.end);
                } else {
                    merged.push(range);
                }
            }
            changed = merged;
            if changed.len() > 65536 {
                static FRAGMENTED: std::sync::Once = std::sync::Once::new();
                FRAGMENTED.call_once(|| eprintln!("nvn: queued CPU delta fragmentation exceeds 65536 exact runs; no widened CPU overwrite authority, ordinary GPU ownership retained"));
                changed.clear();
            }
        }
        let sources = &mut self.asynchronous.storage_sources;
        sources.reads += 1;
        let metadata = changed.len() * std::mem::size_of::<std::ops::Range<usize>>();
        let source_bytes = if bytes.len() + metadata <= SOURCE_BYTES {
            SourceBytes::Retained(bytes.clone())
        } else {
            // Queued packets already own oversized captures. Preserve their
            // exact write proof and identity without pinning another payload.
            SourceBytes::Queued(Arc::downgrade(&bytes))
        };
        let retained = source_bytes.retained_len() + metadata;
        let proof = stamp.as_ref().filter(|_| stable).map(|stamp| CpuProof {
            address,
            stamp: stamp.clone(),
        });
        if let Some(stamp) = stamp {
            while sources.bytes + retained > SOURCE_BYTES || sources.entries.len() >= SOURCE_ENTRIES
            {
                let old = sources.entries.pop_front().ok_or(Error::Argument)?;
                sources.bytes -= old.retained_len();
            }
            sources.bytes += retained;
            sources.entries.push_back(Source {
                key,
                bytes: source_bytes,
                stamp,
                version,
                cpu_changed: changed.clone(),
            });
        } else {
            static REPORT: std::sync::Once = std::sync::Once::new();
            REPORT.call_once(|| eprintln!("nvn: queued storage source has no reusable CPU-write proof; fresh immutable capture retained"));
        }
        Ok((bytes, changed, version, proof))
    }
}
