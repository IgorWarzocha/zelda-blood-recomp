//! Whole canonical values reuse only their original native and canonical proof.
use super::{BackingLease, Baseline, Error, Shadow, State};
use std::ops::Range;

pub(super) struct Witness {
    source: ::memory::CpuSourceStamp,
    value: u64,
}

pub(super) struct ReadPage {
    pub range: Range<usize>,
    pub proof: Option<::memory::CpuWriteStamp>,
    pub source: Option<::memory::CpuSourceStamp>,
}

#[derive(Default)]
pub(super) struct Counts {
    pub checked: u64,
    pub ordinary: u64,
    pub reused: u64,
    pub reused_bytes: u64,
    pub read: u64,
    pub read_bytes: u64,
    pub established: u64,
    pub missing: u64,
    pub changed_value: u64,
    pub changed_native: u64,
    pub changed_canonical: u64,
    pub changed_both: u64,
    pub changed_mapping: u64,
    pub unavailable: u64,
}

impl Baseline {
    /// Call only after the COMPLETE C page equals the actual incoming read.
    /// The original stamp predates that read. A future preparation must validate
    /// it again, rejecting any native/canonical mutation during or after it.
    pub(super) fn remember_canonical_input(
        &mut self,
        source: Option<::memory::CpuSourceStamp>,
    ) -> bool {
        self.canonical_input = source
            .filter(|source| source.range().1 == self.canonical.len() as u64)
            .zip(self.canonical.revision())
            .map(|(source, value)| Witness { source, value });
        self.canonical_input.is_some()
    }

    fn canonical_input_unchanged(
        &mut self,
        memory: &mut ::memory::AddressSpace,
        address: ::memory::GuestAddr,
        size: u64,
        observation: &mut ::memory::CpuWriteObservation,
        counts: &mut Counts,
    ) -> Result<bool, Error> {
        let Some(witness) = &self.canonical_input else {
            counts.missing += 1;
            return Ok(false);
        };
        let unchanged = if self.canonical.revision() != Some(witness.value) {
            counts.changed_value += 1;
            false
        } else {
            use ::memory::CpuSourceStatus;
            match memory
                .cpu_source_status_observed(&witness.source, address, size, observation)
                .map_err(|_| Error::Argument)?
            {
                CpuSourceStatus::Unchanged => true,
                CpuSourceStatus::NativeWrite => {
                    counts.changed_native += 1;
                    false
                }
                CpuSourceStatus::CanonicalWrite => {
                    counts.changed_canonical += 1;
                    false
                }
                CpuSourceStatus::NativeAndCanonicalWrite => {
                    counts.changed_both += 1;
                    false
                }
                CpuSourceStatus::OutsideCapture | CpuSourceStatus::MappingChanged => {
                    counts.changed_mapping += 1;
                    false
                }
            }
        };
        if !unchanged {
            // Rejected evidence can be replaced only by another real read.
            self.canonical_input = None;
        }
        Ok(unchanged)
    }
}

impl Shadow {
    pub(super) fn pages_to_read(
        &self,
        state: &mut State,
        pages: Vec<Range<usize>>,
        ownership: &[Range<usize>],
        blocked: &[Range<usize>],
        observation: &mut ::memory::CpuWriteObservation,
        counts: &mut Counts,
    ) -> Result<Vec<ReadPage>, Error> {
        if pages.is_empty() {
            return Ok(Vec::new());
        }
        let mut guest = match &self.backing {
            BackingLease::Guest { memory, base, .. } => {
                Some((memory.lock().map_err(|_| Error::Argument)?, *base))
            }
            BackingLease::Physical(_) => None,
        };
        let mut selected = Vec::new();
        for range in pages {
            counts.checked += 1;
            let mut proof = None;
            let mut source = None;
            if let Some((memory, base)) = &mut guest {
                let address = ::memory::GuestAddr::new(*base + range.start as u64);
                let size = range.len() as u64;
                if let Some(baseline) = state.pages.get_mut(&range.start) {
                    if let Some(previous) = baseline.proof.as_ref()
                        && !intersects(&range, ownership)
                        && memory
                            .cpu_write_unchanged_observed(previous, observation)
                            .map_err(|_| Error::Argument)?
                    {
                        counts.ordinary += 1;
                        continue;
                    }
                    if baseline.canonical_input_unchanged(
                        memory,
                        address,
                        size,
                        observation,
                        counts,
                    )? {
                        // Equality to current canonical bytes makes every
                        // ordinary C diff a no-op. Acquire the current ordinary
                        // proof independently; seeds, G and writer assignment
                        // still run after selection under the same Shadow lock.
                        baseline.proof = memory
                            .cpu_write_stamp_observed(address, size, observation)
                            .map_err(|_| Error::Argument)?;
                        state
                            .page_index
                            .observation(range.clone(), baseline.proof.is_some());
                        counts.reused += 1;
                        counts.reused_bytes += size;
                        continue;
                    }
                } else {
                    counts.missing += 1;
                }
                proof = memory
                    .cpu_write_stamp_observed(address, size, observation)
                    .map_err(|_| Error::Argument)?;
                // Partial protected updates do not prove their untouched C
                // holes equal the incoming read. Only these existing paths
                // establish complete equality after reading.
                let complete = state.pages.get(&range.start).is_none_or(|baseline| {
                    !intersects(&range, blocked)
                        || (baseline.ownership_proof.is_none() && intersects(&range, ownership))
                });
                if proof.is_some() && complete {
                    source = memory
                        .cpu_source_stamp_observed(address, size, observation)
                        .map_err(|_| Error::Argument)?;
                }
                if proof.is_none() {
                    counts.unavailable += 1;
                    static REPORT: std::sync::Once = std::sync::Once::new();
                    REPORT.call_once(|| eprintln!("nvn: shadow CPU watch unavailable; comparing touched pages at each submission"));
                }
            } else {
                counts.unavailable += 1;
            }
            counts.read += 1;
            counts.read_bytes += range.len() as u64;
            selected.push(ReadPage {
                range,
                proof,
                source,
            });
        }
        Ok(selected)
    }
}

pub(super) fn intersects(range: &Range<usize>, ranges: &[Range<usize>]) -> bool {
    let at = ranges.partition_point(|part| part.end <= range.start);
    ranges.get(at).is_some_and(|part| part.start < range.end)
}

impl Counts {
    pub(super) fn report(&self) {
        if self.checked == 0 {
            return;
        }
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static PREPARATIONS: AtomicU64 = AtomicU64::new(0);
        static TOTALS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];
        let values = [
            self.checked,
            self.ordinary,
            self.reused,
            self.reused_bytes,
            self.read,
            self.read_bytes,
            self.established,
            self.missing,
            self.changed_value,
            self.changed_native,
            self.changed_canonical,
            self.changed_both,
            self.changed_mapping,
            self.unavailable,
        ];
        for (total, value) in TOTALS.iter().zip(values) {
            total.fetch_add(value, Relaxed);
        }
        let n = PREPARATIONS.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            let total = |i: usize| TOTALS[i].load(Relaxed);
            eprintln!(
                "nvn: canonical input witnesses preparations={n} checked_pages={} ordinary_skips={} reused_pages={} reused_bytes={} read_pages={} read_bytes={} established_pages={} missing_witnesses={} changed_values={} native_rejections={} canonical_rejections={} combined_rejections={} mapping_rejections={} unavailable={}; original full-page native/canonical proof and local C revision only; independent G, writer and protection processing",
                total(0),
                total(1),
                total(2),
                total(3),
                total(4),
                total(5),
                total(6),
                total(7),
                total(8),
                total(9),
                total(10),
                total(11),
                total(12),
                total(13),
            );
        }
    }
}
