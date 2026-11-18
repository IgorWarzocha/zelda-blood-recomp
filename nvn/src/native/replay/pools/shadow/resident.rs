//! Checked native contents survive canonical publication, not actual overwrites.
use super::completed::Fragment;
use super::*;
use crate::native::virtual_pool::PublishRenewal;

#[derive(Default)]
pub(super) struct Lineage(BTreeMap<usize, Fragment>);

type SourceMiss = (u64, u64, u64, u64, ::memory::CpuSourceStatus);

impl Lineage {
    pub(super) fn remove(&mut self, cuts: &[Range<usize>]) {
        for cut in cuts {
            self.remove_range(cut);
        }
    }

    fn remove_range(&mut self, cut: &Range<usize>) {
        if cut.is_empty() {
            return;
        }
        // Disjoint fragments permit at most one crossing predecessor and one
        // right remainder. Clipping never renews the original source proof.
        let mut right = None;
        if let Some((_, left)) = self.0.range_mut(..cut.start).next_back()
            && left.range.end > cut.start
        {
            if left.range.end > cut.end {
                right = Some(Fragment {
                    range: cut.end..left.range.end,
                    ..left.clone()
                });
            }
            left.range.end = cut.start;
        }
        for (_, mut removed) in self.0.extract_if(cut.clone(), |_, _| true) {
            if removed.range.end > cut.end {
                removed.range.start = cut.end;
                right = Some(removed);
            }
        }
        if let Some(right) = right {
            self.0.insert(right.range.start, right);
        }
    }

    pub(super) fn retain(&mut self, segments: impl IntoIterator<Item = Fragment>) {
        for segment in segments {
            self.remove_range(&segment.range);
            self.0.insert(segment.range.start, segment);
        }
    }

    pub(super) fn renewals(
        &self,
        shadow: &Shadow,
        changed_pages: &[usize],
    ) -> Vec<(usize, PublishRenewal)> {
        changed_pages
            .iter()
            .flat_map(|&page| {
                self.0
                    .range(page..)
                    .take_while(move |&(&start, _)| shadow.page_start(start) == page)
            })
            .filter_map(|(&start, fragment)| {
                let proof = fragment.proof.as_ref()?;
                Some((
                    start,
                    PublishRenewal {
                        offset: start as u64,
                        size: fragment.range.len() as u64,
                        proof: proof.clone(),
                    },
                ))
            })
            .collect()
    }

    pub(super) fn renew(
        &mut self,
        start: usize,
        proof: ::memory::CpuSourceStamp,
    ) -> Result<(), Error> {
        self.0.get_mut(&start).ok_or(Error::Argument)?.proof = Some(proof);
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
            if span.serial == self.span.serial && span.size != 0 {
                let offset = span.offset as usize;
                let end = (span.offset + span.size) as usize;
                let start = state
                    .resident
                    .0
                    .range(..offset)
                    .next_back()
                    .filter(|(_, f)| f.range.end > offset)
                    .map_or(offset, |(&start, _)| start);
                for fragment in state.resident.0.range(start..end).map(|(_, value)| value) {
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
