//! Checked native contents survive canonical publication, not actual overwrites.
use super::completed::Fragment;
use super::*;
use crate::native::virtual_pool::{PublishPage, PublishRenewal};

#[derive(Default)]
pub(super) struct Lineage(Vec<Fragment>);

type SourceMiss = (u64, u64, u64, u64, ::memory::CpuSourceStatus);

impl Lineage {
    pub(super) fn remove(&mut self, cuts: &[Range<usize>]) {
        if self.0.is_empty() || cuts.is_empty() {
            return;
        }
        if cuts.iter().any(|cut| cut.start >= cut.end)
            || cuts.windows(2).any(|pair| pair[0].end > pair[1].start)
        {
            // Other callers retain their original arbitrary-cut semantics.
            self.0 = std::mem::take(&mut self.0)
                .into_iter()
                .flat_map(|fragment| {
                    super::publication::uncovered(fragment.range.clone(), cuts)
                        .into_iter()
                        .map(move |range| Fragment {
                            range,
                            ..fragment.clone()
                        })
                })
                .collect();
            return;
        }
        let old = std::mem::take(&mut self.0);
        let mut retained = Vec::with_capacity(old.len());
        let mut first = 0;
        for fragment in old {
            while first < cuts.len() && cuts[first].end <= fragment.range.start {
                first += 1;
            }
            let mut at = fragment.range.start;
            for cut in cuts[first..]
                .iter()
                .take_while(|cut| cut.start < fragment.range.end)
            {
                if at < cut.start {
                    retained.push(Fragment {
                        range: at..cut.start,
                        ..fragment.clone()
                    });
                }
                at = at.max(cut.end).min(fragment.range.end);
            }
            if at < fragment.range.end {
                retained.push(Fragment {
                    range: at..fragment.range.end,
                    ..fragment
                });
            }
        }
        self.0 = if retained.is_empty() {
            Vec::new()
        } else {
            retained
        };
    }

    pub(super) fn retain(&mut self, segments: &[Fragment]) {
        let mut cuts: Vec<_> = segments.iter().map(|s| s.range.clone()).collect();
        union(&mut cuts);
        self.remove(&cuts);
        self.0.extend_from_slice(segments);
        self.0.sort_unstable_by_key(|s| s.range.start);
    }

    pub(super) fn renewals(
        &self,
        shadow: &Shadow,
        pages: &[PublishPage<'_>],
    ) -> Vec<(usize, PublishRenewal)> {
        // Device-only lineage is checked by native versions, not CPU stamps.
        // Canonical publication still runs; only impossible stamp renewal is
        // absent, including its page comparisons and historical lineage walk.
        if matches!(shadow.backing, BackingLease::Physical(_)) {
            return Vec::new();
        }
        let changed: std::collections::BTreeSet<_> = pages
            .iter()
            .filter(|p| p.gpu != p.previous_gpu)
            .map(|p| shadow.page_start(p.offset as usize))
            .collect();
        self.0
            .iter()
            .enumerate()
            .filter_map(|(index, fragment)| {
                let proof = fragment.proof.as_ref()?;
                let page = shadow.page_start(fragment.range.start);
                changed.contains(&page).then(|| {
                    (
                        index,
                        PublishRenewal {
                            offset: fragment.range.start as u64,
                            size: fragment.range.len() as u64,
                            proof: proof.clone(),
                        },
                    )
                })
            })
            .collect()
    }

    pub(super) fn renew(
        &mut self,
        index: usize,
        proof: ::memory::CpuSourceStamp,
    ) -> Result<(), Error> {
        self.0.get_mut(index).ok_or(Error::Argument)?.proof = Some(proof);
        Ok(())
    }
}

impl Shadow {
    pub(super) fn invalidate_resident(state: &mut State, cuts: &[Range<usize>]) {
        state.resident.remove(cuts);
        // A completed older snapshot must not recreate residency after a
        // later body copy overwrote the buffer without a guest GPU version.
        for publication in state.publications.values_mut() {
            for cut in cuts {
                let lo = cut.start.max(publication.range.start);
                let hi = cut.end.min(publication.range.end);
                if lo < hi {
                    publication.resident_overwrites.push(lo..hi);
                }
            }
            union(&mut publication.resident_overwrites);
        }
    }

    pub(in crate::native::replay) fn resident_ranges(
        &self,
        runtime: &Runtime,
        spans: &[Span],
    ) -> Result<Vec<Range<u64>>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut result = Vec::new();
        let mut base = 0;
        for span in spans {
            // Cross-backing aliases require their own actual transfer. An
            // address overlap alone does not prove the same physical buffer.
            if span.serial == self.span.serial {
                let start = state
                    .resident
                    .0
                    .partition_point(|f| f.range.end as u64 <= span.offset);
                for fragment in state.resident.0[start..]
                    .iter()
                    .take_while(|f| (f.range.start as u64) < span.offset + span.size)
                {
                    let lo = (fragment.range.start as u64).max(span.offset);
                    let hi = (fragment.range.end as u64).min(span.offset + span.size);
                    if lo < hi {
                        result.push((
                            base + lo - span.offset..base + hi - span.offset,
                            fragment.proof.clone(),
                            lo,
                            hi,
                            fragment.version,
                        ));
                    }
                }
            }
            base += span.size;
        }
        let candidates = result.len();
        if candidates == 0 {
            return Ok(Vec::new());
        }
        let ranges: Vec<_> = result.iter().map(|p| (p.2, p.3 - p.2)).collect();
        result = result
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &ranges)?)
            .filter_map(|(part, version)| (part.4 == version).then_some(part))
            .collect();
        let matching_version = result.len();
        let mut source_miss = None;
        if let BackingLease::Guest { memory, base, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            let mut observation = ::memory::CpuWriteObservation::default();
            let mut valid = Vec::new();
            for part in result {
                if let Some(proof) = &part.1 {
                    let address = *base + part.2;
                    let size = part.3 - part.2;
                    let status = memory
                        .cpu_source_status_observed(
                            proof,
                            ::memory::GuestAddr::new(address),
                            size,
                            &mut observation,
                        )
                        .map_err(|_| Error::Argument)?;
                    if status == ::memory::CpuSourceStatus::Unchanged {
                        valid.push(part);
                    } else if source_miss.is_none() {
                        let (original, length) = proof.range();
                        source_miss = Some((original.get(), length, address, size, status));
                    }
                }
            }
            result = valid;
        }
        let ranges: Vec<_> = result.iter().map(|p| (p.2, p.3 - p.2)).collect();
        let valid: Vec<_> = result
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &ranges)?)
            .filter_map(|(part, version)| (part.4 == version).then_some(part.0))
            .collect();
        report(
            self.span.serial,
            candidates,
            matching_version,
            valid.len(),
            source_miss,
        );
        Ok(valid)
    }

    pub(in crate::native::replay) fn protect_resident(
        &self,
        offset: u64,
        ranges: &[Range<u64>],
        scope: &InputScope,
    ) -> Result<(), Error> {
        let ranges = ranges
            .iter()
            .map(|r| self.range(offset + r.start, r.end - r.start))
            .collect::<Result<Vec<_>, _>>()?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        state.queued_inputs.protect(scope, &ranges)
    }
}

fn report(
    serial: u64,
    candidates: usize,
    matching_version: usize,
    valid: usize,
    source_miss: Option<SourceMiss>,
) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static ACCEPTED: AtomicU64 = AtomicU64::new(0);
    static REJECTED: AtomicU64 = AtomicU64::new(0);
    let counter = if valid != 0 { &ACCEPTED } else { &REJECTED };
    let count = counter.fetch_add(1, Relaxed) + 1;
    if count <= 8 || count.is_power_of_two() {
        eprintln!(
            "nvn: resident native lineage count={count} backing={serial} candidate_fragments={candidates} current_version_fragments={matching_version} original_cpu_proof_and_version_valid={valid} first_source_rejection_original_address_size_query_address_size_status={source_miss:x?}; isolated buffer source only, queued CPU captures retain priority"
        );
    }
}
