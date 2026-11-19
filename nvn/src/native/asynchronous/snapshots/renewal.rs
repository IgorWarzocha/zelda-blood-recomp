//! Event acquire renews CPU generations, not necessarily their immutable payloads.
use super::*;
use crate::native::DeviceSession;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone)]
pub(in crate::native::asynchronous) struct CpuProof {
    pub(super) address: u64,
    pub(super) stamp: ::memory::CpuSourceStamp,
    // Actual visibility mutation clock at the checked handoff, not the
    // producer's ticket. Every later canonical publication gets a larger epoch.
    pub(super) canonical_epoch: u64,
}

impl CpuProof {
    fn status(
        &self,
        memory: &mut ::memory::AddressSpace,
        size: u64,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<::memory::CpuSourceStatus, ::memory::Error> {
        memory.cpu_source_status_observed(
            &self.stamp,
            ::memory::GuestAddr::new(self.address),
            size,
            observation,
        )
    }

    pub(super) fn unchanged(
        &self,
        memory: &mut ::memory::AddressSpace,
        size: u64,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<bool, ::memory::Error> {
        // Cached slices retain the ORIGINAL stamp. Other native pages and
        // canonical bytes outside this interval cannot reject it; a native
        // store on any selected page still does, including same-value/ABA.
        Ok(self.status(memory, size, observation)? == ::memory::CpuSourceStatus::Unchanged)
    }

    pub(super) fn canonical_unchanged(
        &self,
        memory: &mut ::memory::AddressSpace,
        size: u64,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<bool, ::memory::Error> {
        Ok(matches!(
            self.status(memory, size, observation)?,
            ::memory::CpuSourceStatus::Unchanged | ::memory::CpuSourceStatus::NativeWrite
        ))
    }
}

impl DeviceSession {
    pub(super) fn renew_cpu_sources(&self, ranges: &mut Vec<Snapshot>) -> Result<bool, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("cpu-input-acquire", "source-proof");
        timing.resource(0, ranges.iter().map(|r| r.bytes.len() as u64).sum());
        // Every acquire starts a new period: a previous command's harvest must
        // never acknowledge native stores made before this release/acquire.
        let mut observation = ::memory::CpuWriteObservation::default();
        let spans = {
            let pools = self.pool_catalog()?;
            ranges
                .iter()
                .map(|r| pools.storage_span(r.serial, r.offset, r.bytes.len() as u64))
                .collect::<Result<Vec<_>, _>>()?
        };
        // Check all actual ranges under one writer observation, including hits.
        self.counter_span_dependency(&spans)?;
        let versions = |ranges: &[Snapshot]| -> Result<Vec<u64>, Error> {
            // Retain one consistent set of immutable roots, then let independent
            // canonical publication proceed while these interval queries run.
            let roots: Vec<_> = {
                let visibility = self
                    .shared
                    .sync
                    .visibility
                    .lock()
                    .map_err(|_| Error::Argument)?;
                ranges
                    .iter()
                    .map(|r| visibility.canonical_sources.get(&r.serial).cloned())
                    .collect()
            };
            ranges
                .iter()
                .zip(roots)
                .map(|(r, versions)| {
                    versions
                        .as_ref()
                        .map_or(Ok(0), |v| v.version(r.offset, r.bytes.len() as u64))
                })
                .collect()
        };
        let before = versions(ranges)?;
        let observed = {
            let mut memory = self.shared.memory.lock().map_err(|_| Error::Argument)?;
            ranges
                .iter()
                .zip(&spans)
                .zip(&before)
                .map(|((r, span), version)| match &r.cpu_proof {
                    Some(proof)
                        if span.cpu_address == Some(proof.address)
                            && *version == r.canonical_version =>
                    {
                        proof
                            .unchanged(&mut memory, span.size, &mut observation)
                            .map_err(|e| {
                                Error::Unsupported(format!(
                                    "acquired CPU source observation: {e:?}"
                                ))
                            })
                    }
                    _ => Ok(false),
                })
                .collect::<Result<Vec<_>, Error>>()?
        };
        // The version lock must not overlap the native memory observation.
        let after = versions(ranges)?;
        let (mut reused, mut copied) = (0u64, 0u64);
        let mut replacements = Vec::new();
        for (i, ((r, span), unchanged)) in ranges.iter().zip(spans).zip(observed).enumerate() {
            let size = r.bytes.len() as u64;
            if unchanged && before[i] == after[i] {
                reused += size;
            } else {
                timing.advance("fresh-canonical-source");
                let (captured, read_bytes) = self.capture_storage_sources(
                    span,
                    &mut observation,
                    "cpu-input-renewal-source",
                )?;
                replacements.push((i, captured));
                copied += read_bytes;
                reused += size - read_bytes;
            }
        }
        let mut changed_layout = false;
        for (i, captured) in &replacements {
            let old = &ranges[*i];
            changed_layout |= captured.len() != 1
                || captured[0].serial != old.serial
                || captured[0].offset != old.offset
                || captured[0].bytes.len() != old.bytes.len();
        }
        if changed_layout {
            let mut replacements = replacements.into_iter().peekable();
            let mut refreshed = Vec::new();
            for (i, old) in std::mem::take(ranges).into_iter().enumerate() {
                if replacements.peek().is_some_and(|(index, _)| *index == i) {
                    refreshed.extend(replacements.next().unwrap().1);
                } else {
                    refreshed.push(old);
                }
            }
            *ranges = refreshed;
        } else {
            for (i, mut captured) in replacements {
                ranges[i] = captured.pop().ok_or(Error::Argument)?;
            }
        }
        for r in ranges {
            // Acquired canonical bytes have no old CPU-delta overwrite claim.
            // The caller still replays every invalidation after read_epoch.
            r.invalid.clear();
            r.cpu_changed.clear();
            r.last_invalidation = None;
            r.first_full_invalidation = None;
        }
        static CALLS: AtomicU64 = AtomicU64::new(0);
        static REUSED: AtomicU64 = AtomicU64::new(0);
        static COPIED: AtomicU64 = AtomicU64::new(0);
        let reused = REUSED.fetch_add(reused, Ordering::Relaxed) + reused;
        let copied = COPIED.fetch_add(copied, Ordering::Relaxed) + copied;
        let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
        if calls.is_power_of_two() {
            eprintln!(
                "nvn: EXPERIMENT acquired CPU source renewal calls={calls} reused_bytes={reused} copied_bytes={copied}; fresh native observations, canonical versions and exact later invalidations retained"
            );
        }
        Ok(changed_layout)
    }
}
