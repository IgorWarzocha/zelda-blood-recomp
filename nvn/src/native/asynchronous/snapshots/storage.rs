//! Optional candidate capture is distinct from executed descriptor admission.
use super::*;
use crate::native::{replay::Range, virtual_pool::Span};
use std::{collections::VecDeque, sync::Arc};

const SOURCE_BYTES: usize = 128 * 1024 * 1024;
const SOURCE_ENTRIES: usize = 2048;

struct Source {
    key: (u64, u64, u64),
    bytes: Arc<Vec<u8>>,
    stamp: ::memory::CpuWriteStamp,
    version: u64,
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
            (missing.address == range.address && (range.size == 0 || missing.size == range.size))
                .then(|| error.clone())
        }))
    }

    /// Reuse only proven unchanged native CPU bytes at the same live physical
    /// backing and exact GPU mutation version. No proof means a fresh copy.
    pub(in crate::native::asynchronous) fn capture_storage_source(
        &mut self,
        span: Span,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<Arc<Vec<u8>>, Error> {
        let key = (span.serial, span.offset, span.size);
        let address = span.cpu_address.ok_or(Error::Argument)?;
        let version = self.texture_source_version(span.serial, span.offset, span.size)?;
        let old = self
            .asynchronous
            .storage_sources
            .entries
            .iter()
            .position(|s| s.key == key)
            .and_then(|i| self.asynchronous.storage_sources.entries.remove(i));
        let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
        if let Some(old) = old {
            self.asynchronous.storage_sources.bytes -= old.bytes.len();
            if old.version == version
                && memory
                    .cpu_write_unchanged_observed(&old.stamp, observation)
                    .map_err(|e| {
                        Error::Unsupported(format!("queued storage source observation: {e:?}"))
                    })?
            {
                let bytes = old.bytes.clone();
                let sources = &mut self.asynchronous.storage_sources;
                sources.bytes += bytes.len();
                sources.entries.push_back(old);
                sources.hits += 1;
                if sources.hits.is_power_of_two() {
                    eprintln!(
                        "nvn: queued storage immutable_source_hits={} source_reads={} latest_bytes={}",
                        sources.hits, sources.reads, span.size
                    );
                }
                return Ok(bytes);
            }
        }
        let stamp = memory
            .cpu_write_stamp_observed(::memory::GuestAddr::new(address), span.size, observation)
            .map_err(|e| Error::Unsupported(format!("queued storage source stamp: {e:?}")))?;
        drop(memory);
        let bytes = Arc::new(self.gpu_storage_read(
            span.serial,
            span.offset,
            usize::try_from(span.size).map_err(|_| Error::Argument)?,
        )?);
        let sources = &mut self.asynchronous.storage_sources;
        sources.reads += 1;
        if let Some(stamp) = stamp.filter(|_| bytes.len() <= SOURCE_BYTES) {
            while sources.bytes + bytes.len() > SOURCE_BYTES
                || sources.entries.len() >= SOURCE_ENTRIES
            {
                let old = sources.entries.pop_front().ok_or(Error::Argument)?;
                sources.bytes -= old.bytes.len();
            }
            sources.bytes += bytes.len();
            sources.entries.push_back(Source {
                key,
                bytes: bytes.clone(),
                stamp,
                version,
            });
        } else {
            static REPORT: std::sync::Once = std::sync::Once::new();
            REPORT.call_once(|| eprintln!("nvn: queued storage source has no reusable CPU-write proof or exceeds 128 MiB; fresh immutable capture retained"));
        }
        Ok(bytes)
    }
}
