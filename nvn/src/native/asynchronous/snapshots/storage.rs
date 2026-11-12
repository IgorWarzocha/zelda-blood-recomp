//! Immutable CPU generations shared by queue capture and event acquire.
use super::*;
use crate::native::{replay::Range, virtual_pool::Span};
mod cache;
mod delta;
pub(in crate::native::asynchronous) use cache::Sources;
use cache::{FRAGMENT_BYTES, Source};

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

    pub(super) fn capture_storage_sources(
        &self,
        span: Span,
        observation: &mut ::memory::CpuWriteObservation,
        kind: &'static str,
    ) -> Result<(Vec<Snapshot>, u64), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(kind, "source-proof");
        timing.resource(span.serial, span.size);
        span.cpu_address.ok_or(Error::Argument)?;
        self.counter_span_dependency(&[span])?;
        let end = span.offset.checked_add(span.size).ok_or(Error::Argument)?;
        let old = self
            .asynchronous
            .storage_sources
            .lock()
            .map_err(|_| Error::Argument)?
            .overlapping(span.serial, span.offset, end);
        let mut at = span.offset;
        let mut snapshots = Vec::new();
        let mut read_bytes = 0;
        for source in old {
            read_bytes += self.capture_source_gap(
                span,
                at,
                source.offset,
                observation,
                &mut snapshots,
                &mut timing,
            )?;
            at = source.offset + source.size as u64;
            let (snapshot, read) = self.capture_source_piece(
                span,
                source.offset,
                source.size as u64,
                Some(source),
                observation,
                &mut timing,
            )?;
            snapshots.push(snapshot);
            read_bytes += read;
        }
        read_bytes +=
            self.capture_source_gap(span, at, end, observation, &mut snapshots, &mut timing)?;
        Ok((snapshots, read_bytes))
    }

    fn capture_source_gap(
        &self,
        span: Span,
        mut start: u64,
        end: u64,
        observation: &mut ::memory::CpuWriteObservation,
        snapshots: &mut Vec<Snapshot>,
        timing: &mut crate::native::replay::phase_profile::Span,
    ) -> Result<u64, Error> {
        let mut read_bytes = 0;
        while start < end {
            let size = (end - start).min(FRAGMENT_BYTES);
            let (snapshot, read) =
                self.capture_source_piece(span, start, size, None, observation, timing)?;
            snapshots.push(snapshot);
            read_bytes += read;
            start += size;
        }
        Ok(read_bytes)
    }

    fn capture_source_piece(
        &self,
        span: Span,
        offset: u64,
        size: u64,
        old: Option<Source>,
        observation: &mut ::memory::CpuWriteObservation,
        timing: &mut crate::native::replay::phase_profile::Span,
    ) -> Result<(Snapshot, u64), Error> {
        let address = span
            .cpu_address
            .ok_or(Error::Argument)?
            .checked_add(offset - span.offset)
            .ok_or(Error::Argument)?;
        let part = Span {
            offset,
            size,
            cpu_address: Some(address),
            ..span
        };
        timing.advance("source-proof");
        let version = self.canonical_source_version(part.serial, offset, size)?;
        let previous = old.as_ref().and_then(Source::bytes);
        let unchanged = if let Some(old) = old.as_ref().filter(|old| {
            old.version == version && old.proof.address == address && previous.is_some()
        }) {
            self.memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged_observed(&old.proof.stamp, observation)
                .map_err(|e| {
                    Error::Unsupported(format!("queued CPU fragment observation: {e:?}"))
                })?
        } else {
            false
        };
        // Never hold AddressSpace while acquiring the canonical version lock.
        let unchanged =
            unchanged && self.canonical_source_version(part.serial, offset, size)? == version;
        let (bytes, canonical_version, cpu_proof, cpu_changed) = if unchanged {
            let old = old.as_ref().ok_or(Error::Argument)?;
            (
                previous.clone().ok_or(Error::Argument)?,
                version,
                Some(old.proof.clone()),
                old.changed.clone(),
            )
        } else {
            timing.advance("fresh-canonical-source");
            let (bytes, version, proof) = self.capture_cpu_source(part, observation)?;
            timing.advance("source-validation-and-delta");
            let changed = match (old.as_ref(), previous.as_ref()) {
                (Some(old), Some(previous)) if old.version == version && proof.is_some() => {
                    delta::changed(previous, &bytes, &old.changed)
                }
                _ => Vec::new(),
            };
            (bytes, version, proof, changed)
        };
        let mut sources = self
            .asynchronous
            .storage_sources
            .lock()
            .map_err(|_| Error::Argument)?;
        if let Some(proof) = cpu_proof.as_ref().filter(|_| !unchanged) {
            sources.insert(Source::new(
                part.serial,
                offset,
                bytes.clone(),
                proof.clone(),
                canonical_version,
                cpu_changed.clone(),
            ));
        }
        if unchanged {
            sources.hits += 1;
            sources.reused_bytes += size;
        } else {
            sources.reads += 1;
            sources.read_bytes += size;
        }
        if (sources.hits + sources.reads).is_power_of_two() {
            eprintln!(
                "nvn: EXPERIMENT immutable CPU fragments hits={} reads={} reused_bytes={} read_bytes={} published_bytes={}; canonical/native proofs and exact CPU deltas retained",
                sources.hits,
                sources.reads,
                sources.reused_bytes,
                sources.read_bytes,
                sources.published_bytes
            );
        }
        Ok((
            Snapshot {
                serial: part.serial,
                offset,
                bytes,
                canonical_version,
                cpu_proof,
                cpu_changed,
                invalid: Vec::new(),
                last_invalidation: None,
                first_full_invalidation: None,
            },
            if unchanged { 0 } else { size },
        ))
    }

    /// Bytes already merged and stored behind physical completion. Their fresh
    /// post-store stamps are source proofs, never new CPU overwrite authority.
    pub(in crate::native) fn retain_published_cpu_sources(
        &self,
        serial: u64,
        published: Vec<crate::native::virtual_pool::PublishedSource>,
    ) -> Result<(), Error> {
        for source in published {
            let version =
                self.canonical_source_version(serial, source.offset, source.size as u64)?;
            let bytes = SourceSlice {
                bytes: source.bytes,
                offset: source.bytes_offset,
                size: source.size,
            };
            let proof = CpuProof {
                address: source.address,
                stamp: source.proof,
            };
            let mut sources = self
                .asynchronous
                .storage_sources
                .lock()
                .map_err(|_| Error::Argument)?;
            sources.published_bytes += source.size as u64;
            sources.insert(Source::new(
                serial,
                source.offset,
                bytes,
                proof,
                version,
                Vec::new(),
            ));
        }
        Ok(())
    }
}
