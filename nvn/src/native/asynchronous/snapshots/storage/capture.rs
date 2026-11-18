//! One span checks immutable source proofs and transfers its missing parts as a batch.
use super::*;
use crate::native::range_versions::Versions;
use std::sync::Arc;
mod statistics;

struct Piece {
    span: Span,
    old: Option<Source>,
    previous: Option<SourceSlice>,
}

impl Piece {
    fn new(span: Span, offset: u64, size: u64, old: Option<Source>) -> Result<Self, Error> {
        let address = span
            .cpu_address
            .ok_or(Error::Argument)?
            .checked_add(offset.checked_sub(span.offset).ok_or(Error::Argument)?)
            .ok_or(Error::Argument)?;
        Ok(Self {
            span: Span {
                offset,
                size,
                cpu_address: Some(address),
                ..span
            },
            previous: old.as_ref().and_then(Source::bytes),
            old,
        })
    }
}

fn gap(pieces: &mut Vec<Piece>, span: Span, mut start: u64, end: u64) -> Result<(), Error> {
    while start < end {
        let size = (end - start).min(FRAGMENT_BYTES);
        pieces.push(Piece::new(span, start, size, None)?);
        start += size;
    }
    Ok(())
}

impl Runtime {
    pub(in crate::native::asynchronous::snapshots) fn canonical_source_snapshot(
        &self,
        serial: u64,
    ) -> Result<(u64, Versions), Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok((
            visibility.epoch,
            visibility
                .canonical_sources
                .get(&serial)
                .cloned()
                .unwrap_or_default(),
        ))
    }

    pub(in crate::native::asynchronous::snapshots) fn capture_storage_sources(
        &self,
        span: Span,
        observation: &mut ::memory::CpuWriteObservation,
        kind: &'static str,
    ) -> Result<(Vec<Snapshot>, u64), Error> {
        self.capture_tagged_sources(span, observation, kind, 0)
    }

    pub(in crate::native::asynchronous::snapshots) fn capture_tagged_sources(
        &self,
        span: Span,
        observation: &mut ::memory::CpuWriteObservation,
        kind: &'static str,
        input_kinds: u8,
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
        let mut pieces = Vec::new();
        let mut at = span.offset;
        for source in old {
            gap(&mut pieces, span, at, source.offset)?;
            at = source.offset + source.size as u64;
            pieces.push(Piece::new(
                span,
                source.offset,
                source.size as u64,
                Some(source),
            )?);
        }
        gap(&mut pieces, span, at, end)?;
        if pieces.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let (_, before) = self.canonical_source_snapshot(span.serial)?;
        let versions = pieces
            .iter()
            .map(|p| before.version(p.span.offset, p.span.size))
            .collect::<Result<Vec<_>, _>>()?;
        let mut reused = Vec::with_capacity(pieces.len());
        {
            let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
            for (piece, &version) in pieces.iter().zip(&versions) {
                let valid = match &piece.old {
                    Some(old)
                        if version <= old.proof.canonical_epoch
                            && Some(old.proof.address) == piece.span.cpu_address
                            && piece.previous.is_some() =>
                    {
                        old.proof
                            .unchanged(&mut memory, piece.span.size, observation)
                            .map_err(|e| {
                                Error::Unsupported(format!(
                                    "queued CPU fragment observation: {e:?}"
                                ))
                            })?
                    }
                    _ => false,
                };
                reused.push(valid);
            }
        }
        // Never overlap AddressSpace and visibility locks. Equal immutable
        // roots prove the WHOLE backing unchanged; only changes need exact work.
        let (_, after) = self.canonical_source_snapshot(span.serial)?;
        if !before.same_snapshot(&after) {
            for ((piece, &version), valid) in pieces.iter().zip(&versions).zip(&mut reused) {
                *valid &= after.version(piece.span.offset, piece.span.size)? == version;
            }
        }
        let missing: Vec<_> = pieces
            .iter()
            .zip(&reused)
            .filter_map(|(piece, reused)| (!reused).then_some(piece.span))
            .collect();
        let stats =
            statistics::SourceMisses::capture(kind, input_kinds, span, &pieces, &versions, &reused);
        timing.advance("fresh-canonical-source");
        let captured = self.capture_cpu_source_parts(span.serial, &missing, observation)?;
        timing.advance("source-validation-and-delta");
        let mut comparable = Vec::with_capacity(captured.len());
        if !captured.is_empty() {
            let mut closing = ::memory::CpuWriteObservation::default();
            let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
            for (piece, (_, version, proof)) in pieces
                .iter()
                .zip(&reused)
                .filter_map(|(piece, reused)| (!reused).then_some(piece))
                .zip(&captured)
            {
                let same_canonical = match &piece.old {
                    Some(old)
                        if *version <= old.proof.canonical_epoch
                            && Some(old.proof.address) == piece.span.cpu_address
                            && piece.previous.is_some()
                            && proof.is_some() =>
                    {
                        // Canonical stores update AddressSpace before their
                        // NVN metadata. A change in that publication window is
                        // never a CPU value delta against the original source.
                        old.proof
                            .canonical_unchanged(&mut memory, piece.span.size, &mut closing)
                            .map_err(|e| {
                                Error::Unsupported(format!("queued CPU delta observation: {e:?}"))
                            })?
                    }
                    _ => false,
                };
                comparable.push(same_canonical);
            }
        }
        let mut captured = captured.into_iter().zip(comparable);
        let mut snapshots = Vec::with_capacity(pieces.len());
        let mut read_bytes = 0;
        let mut read_without_proof = 0;
        for ((piece, version), &reused) in pieces.into_iter().zip(versions).zip(&reused) {
            let (bytes, canonical_version, cpu_proof, cpu_changed) = if reused {
                let old = piece.old.ok_or(Error::Argument)?;
                (
                    piece.previous.ok_or(Error::Argument)?,
                    version,
                    Some(old.proof),
                    old.changed,
                )
            } else {
                read_bytes += piece.span.size;
                let ((bytes, version, proof), comparable) =
                    captured.next().ok_or(Error::Argument)?;
                if stats.is_some() && proof.is_none() {
                    read_without_proof += piece.span.size;
                }
                let changed = match (piece.old.as_ref(), piece.previous.as_ref()) {
                    (Some(old), Some(previous)) if comparable => {
                        delta::changed(previous, &bytes, &old.changed)
                    }
                    _ => Vec::new(),
                };
                (bytes, version, proof, changed)
            };
            snapshots.push(Snapshot {
                serial: span.serial,
                offset: piece.span.offset,
                bytes,
                canonical_version,
                cpu_proof,
                cpu_changed,
                invalid: Vec::new(),
                last_invalidation: None,
                first_full_invalidation: None,
            });
        }
        let mut sources = self
            .asynchronous
            .storage_sources
            .lock()
            .map_err(|_| Error::Argument)?;
        for (snapshot, reused) in snapshots.iter().zip(reused) {
            sources.record(snapshot, reused);
        }
        if let Some(stats) = stats {
            let charge = sources.charge();
            drop(sources);
            stats.report(span.size, read_bytes, read_without_proof, charge);
        }
        Ok((snapshots, read_bytes))
    }

    fn capture_cpu_source_parts(
        &self,
        serial: u64,
        spans: &[Span],
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<Vec<(SourceSlice, u64, Option<CpuProof>)>, Error> {
        if spans.is_empty() {
            return Ok(Vec::new());
        }
        let (canonical_epoch, before) = self.canonical_source_snapshot(serial)?;
        let versions = spans
            .iter()
            .map(|span| before.version(span.offset, span.size))
            .collect::<Result<Vec<_>, _>>()?;
        let stamps = {
            let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
            spans
                .iter()
                .map(|span| {
                    memory
                        .cpu_source_stamp_observed(
                            ::memory::GuestAddr::new(span.cpu_address.ok_or(Error::Argument)?),
                            span.size,
                            observation,
                        )
                        .map_err(|e| Error::Unsupported(format!("queued CPU source stamp: {e:?}")))
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let ranges: Vec<_> = spans.iter().map(|span| (span.offset, span.size)).collect();
        let bytes = Arc::new(self.gpu_storage_read_parts(serial, &ranges)?);
        let stable = {
            // A new observation closes every copied part. The pre-copy harvest
            // must never acknowledge stores made during this canonical read.
            let mut closing = ::memory::CpuWriteObservation::default();
            let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
            stamps
                .iter()
                .map(|stamp| match stamp {
                    Some(stamp) => memory
                        .cpu_source_unchanged_observed(stamp, &mut closing)
                        .map_err(|e| {
                            Error::Unsupported(format!("queued CPU source validation: {e:?}"))
                        }),
                    None => Ok(false),
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let (_, after) = self.canonical_source_snapshot(serial)?;
        let whole_unchanged = before.same_snapshot(&after);
        let mut result = Vec::with_capacity(spans.len());
        let mut offset = 0;
        for (((span, version), stamp), stable) in spans.iter().zip(versions).zip(stamps).zip(stable)
        {
            let proof = if stable
                && (whole_unchanged || after.version(span.offset, span.size)? == version)
            {
                stamp.map(|stamp| CpuProof {
                    address: span.cpu_address.unwrap(),
                    stamp,
                    canonical_epoch,
                })
            } else {
                None
            };
            let size = usize::try_from(span.size).map_err(|_| Error::Argument)?;
            result.push((
                SourceSlice {
                    bytes: bytes.clone(),
                    offset,
                    size,
                },
                version,
                proof,
            ));
            offset += size;
        }
        Ok(result)
    }
}
