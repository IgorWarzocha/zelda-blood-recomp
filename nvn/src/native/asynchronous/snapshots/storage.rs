//! Immutable CPU generations shared by queue capture and event acquire.
use super::*;
use crate::native::DeviceSession;
use crate::native::{replay::Range, virtual_pool::Span};
mod cache;
mod capture;
mod delta;
mod failures;
pub(in crate::native::asynchronous) use cache::Sources;
use cache::{FRAGMENT_BYTES, Source};
pub(in crate::native) use failures::StorageFailures;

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

impl DeviceSession {
    pub(in crate::native) fn captured_storage_failure(
        &self,
        range: Range,
    ) -> Result<Option<Error>, Error> {
        let failures = {
            let visibility = self
                .shared
                .sync
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            let Some(packet) = &visibility.active else {
                return Ok(None);
            };
            packet.missing_storage.clone()
        };
        Ok(failures.failure(range))
    }

    /// Bytes already merged and stored behind physical completion. Their fresh
    /// post-store stamps are source proofs, never new CPU overwrite authority.
    pub(in crate::native) fn retain_published_cpu_sources(
        &self,
        serial: u64,
        published: Vec<crate::native::virtual_pool::PublishedSource>,
    ) -> Result<(), Error> {
        let (canonical_epoch, _) = self.canonical_source_snapshot(serial)?;
        let published = published
            .into_iter()
            .map(|source| {
                let bytes = SourceSlice {
                    bytes: source.bytes,
                    offset: source.bytes_offset,
                    size: source.size,
                };
                let proof = CpuProof {
                    address: source.address,
                    stamp: source.proof,
                    canonical_epoch,
                };
                Source::new(serial, source.offset, bytes, proof, Vec::new())
            })
            .collect::<Vec<_>>();
        let mut sources = self
            .shared
            .sync
            .storage_sources
            .lock()
            .map_err(|_| Error::Argument)?;
        for source in published {
            sources.published_bytes += source.size as u64;
            sources.insert(source);
        }
        Ok(())
    }
}
