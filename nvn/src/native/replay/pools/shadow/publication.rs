//! Touched CPU pages seed this body without overwriting earlier sealed producers.
use super::{Arc, BackingLease, Baseline, Error, Shadow, State, union};
use std::ops::Range;

struct ReadPage {
    range: Range<usize>,
    proof: Option<::memory::CpuWriteStamp>,
}

impl Shadow {
    fn prepare_inner(&self, state: &mut State) -> Result<Vec<vk::BufferUpload>, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "buffer-prologue",
            "owned-page-selection",
        );
        timing.resource(self.span.serial, self.span.size);
        let mut touched = std::mem::take(&mut state.touched);
        state.input_generation = state
            .input_generation
            .checked_add(1)
            .ok_or(Error::Argument)?;
        union(&mut touched);
        let mut uploads = Vec::new();
        let page = ::memory::PAGE_SIZE as usize;
        let base = self.span.cpu_address.unwrap_or(0) as usize;
        let mut pages = Vec::new();
        for range in touched {
            let mut lo = self.page_start(range.start);
            while lo < range.end {
                let hi = (lo + page - (base + lo) % page).min(self.span.size as usize);
                pages.push(lo..hi);
                lo = hi;
            }
        }
        pages.sort_unstable_by_key(|p| p.start);
        pages.dedup_by_key(|p| p.start);
        let mut owned: Vec<_> = state
            .writers
            .iter()
            .filter(|w| w.sealed || w.submitted)
            .map(|w| w.range.clone())
            .collect();
        union(&mut owned);
        let mut owned_at = 0;
        let mut skipped = 0;
        pages.retain(|range| {
            while owned_at < owned.len() && owned[owned_at].end <= range.start {
                owned_at += 1;
            }
            let fully_owned = owned
                .get(owned_at)
                .is_some_and(|owner| owner.start <= range.start && range.end <= owner.end)
                && state.pages.get(&range.start).is_some_and(|baseline| {
                    baseline.ownership_proof.is_some() && baseline.canonical.len() == range.len()
                });
            if fully_owned {
                skipped += range.len();
            }
            !fully_owned
        });
        report_owned_pages(skipped);
        // Fully owned pages consume no CPU bytes in this prologue. Keep their
        // ORIGINAL ownership proof: publication still detects illegal native
        // stores, including ABA. Queued CPU copies retain their own seeds.
        let mut blocked = owned;
        blocked.extend(std::mem::take(&mut state.gpu_inputs));
        state.queued_inputs.block_prologue(&mut blocked);
        union(&mut blocked);
        timing.advance("CPU-page-observation");
        let mut observation = ::memory::CpuWriteObservation::default();
        if let BackingLease::Guest { memory, base, .. } = &self.backing {
            let mut coverage = pages.clone();
            union(&mut coverage);
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            for range in coverage {
                // Harvest contiguous touched pages together; per-page proofs
                // below share this observation without one ioctl per page.
                memory
                    .cpu_write_stamp_observed(
                        ::memory::GuestAddr::new(*base + range.start as u64),
                        range.len() as u64,
                        &mut observation,
                    )
                    .map_err(|_| Error::Argument)?;
            }
        }
        timing.advance("CPU-page-read-and-upload-diff");
        let mut pages = self.pages_to_read(state, pages, &mut observation)?;
        let mut at = 0;
        while at < pages.len() {
            let first = at;
            let start = pages[at].range.start;
            let mut end = pages[at].range.end;
            at += 1;
            // Bound scratch, not coverage: never bridge skipped unchanged or
            // fully owned pages. Each selected page keeps its own CPU proof.
            while at < pages.len()
                && pages[at].range.start == end
                && pages[at].range.end - start <= 1024 * 1024
            {
                end = pages[at].range.end;
                at += 1;
            }
            let bytes = Arc::new(self.backing.read(start as u64, end - start)?);
            for page in &mut pages[first..at] {
                let next_proof = page.proof.take();
                let range = &page.range;
                let current = &bytes[range.start - start..range.end - start];
                let Some(baseline) = state.pages.get_mut(&range.start) else {
                    // Initialize only actually exposed pages, never allocation
                    // holes. The two baselines still own separate byte storage.
                    state.pages.insert(
                        range.start,
                        Baseline {
                            canonical: current.to_vec(),
                            gpu: current.to_vec().into(),
                            proof: next_proof,
                            ownership_proof: None,
                        },
                    );
                    for part in uncovered(range.clone(), &blocked) {
                        append_upload(
                            &mut uploads,
                            part.start as u64,
                            &bytes,
                            part.start - start..part.end - start,
                        )?;
                    }
                    continue;
                };
                baseline.proof = next_proof;
                for part in uncovered(range.clone(), &blocked) {
                    copy_changed(baseline, &bytes, start, range.start, part, &mut uploads)?;
                }
            }
        }
        timing.advance("input-baselines-and-ownership");
        self.prepare_unclaimed_inputs(state)?;
        if matches!(self.backing, BackingLease::Guest { .. }) {
            // Overlapping new writers need the same original page proof. Visit
            // their exact union once; keep every recorded writer/ticket intact.
            let mut pending: Vec<_> = state
                .writers
                .iter()
                .filter(|writer| !writer.submitted)
                .map(|writer| writer.range.clone())
                .collect();
            union(&mut pending);
            for range in pending {
                let mut lo = range.start;
                while lo < range.end {
                    let page = self.page_start(lo);
                    let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                    if baseline.ownership_proof.is_none() {
                        baseline.ownership_proof = Some(baseline.proof.clone().ok_or_else(|| {
                            Error::Unsupported("asynchronous canonical GPU writer requires native CPU write observation".into())
                        })?);
                    }
                    lo = (page + baseline.canonical.len()).min(range.end);
                }
            }
        }
        // Protected queued bytes did not consume this observation's CPU value.
        // Do not acknowledge it for a later command after protection expires.
        // Writer ownership proofs above remain frozen independently.
        let State {
            pages,
            queued_inputs,
            ..
        } = state;
        for range in queued_inputs.ranges() {
            for (_, baseline) in pages.range_mut(self.page_start(range.start)..range.end) {
                baseline.proof = None;
            }
        }
        Ok(uploads)
    }

    fn pages_to_read(
        &self,
        state: &State,
        pages: Vec<Range<usize>>,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<Vec<ReadPage>, Error> {
        let mut guest = match &self.backing {
            BackingLease::Guest { memory, base, .. } => {
                Some((memory.lock().map_err(|_| Error::Argument)?, *base))
            }
            BackingLease::Physical(_) => None,
        };
        let mut selected = Vec::new();
        for range in pages {
            let mut proof = None;
            if let Some((memory, base)) = &mut guest {
                if let Some(previous) = state.pages.get(&range.start).and_then(|p| p.proof.as_ref())
                {
                    if memory
                        .cpu_write_unchanged_observed(previous, observation)
                        .map_err(|_| Error::Argument)?
                    {
                        continue;
                    }
                }
                proof = memory
                    .cpu_write_stamp_observed(
                        ::memory::GuestAddr::new(*base + range.start as u64),
                        range.len() as u64,
                        observation,
                    )
                    .map_err(|_| Error::Argument)?;
                if proof.is_none() {
                    static REPORT: std::sync::Once = std::sync::Once::new();
                    REPORT.call_once(|| eprintln!("nvn: shadow CPU watch unavailable; comparing touched pages at each submission"));
                }
            }
            selected.push(ReadPage { range, proof });
        }
        Ok(selected)
    }
}

pub(super) fn uncovered(
    range: Range<usize>,
    blocked: &[Range<usize>],
) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut lo = range.start;
    let mut at = blocked.partition_point(|r| r.end <= lo);
    std::iter::from_fn(move || {
        while let Some(owner) = blocked.get(at).filter(|r| r.start < range.end) {
            at += 1;
            let part = lo..owner.start.min(range.end);
            lo = lo.max(owner.end).min(range.end);
            if !part.is_empty() {
                return Some(part);
            }
        }
        if lo < range.end {
            let part = lo..range.end;
            lo = range.end;
            Some(part)
        } else {
            None
        }
    })
}

fn copy_changed(
    baseline: &mut Baseline,
    current: &Arc<Vec<u8>>,
    captured_base: usize,
    base: usize,
    range: Range<usize>,
    uploads: &mut Vec<vk::BufferUpload>,
) -> Result<(), Error> {
    let part = range.start - base..range.end - base;
    let source = range.start - captured_base..range.end - captured_base;
    let bytes = &current[source.clone()];
    if bytes == &baseline.canonical[part.clone()] {
        return Ok(());
    }
    // Page proofs still cover every observed byte. Transfer only changed
    // sectors inside this already-unowned range, not an entire page for one
    // changed uniform. Bound fragmentation to eight runs per 4 KiB page.
    const SECTOR: usize = 256;
    let mut at = 0;
    while at < bytes.len() {
        let end = (at + SECTOR).min(bytes.len());
        if bytes[at..end] == baseline.canonical[part.start + at..part.start + end] {
            at = end;
            continue;
        }
        let first = at;
        at = end;
        while at < bytes.len() {
            let end = (at + SECTOR).min(bytes.len());
            if bytes[at..end] == baseline.canonical[part.start + at..part.start + end] {
                break;
            }
            at = end;
        }
        append_upload(
            uploads,
            (range.start + first) as u64,
            current,
            source.start + first..source.start + at,
        )?;
        let destination = part.start + first..part.start + at;
        baseline.canonical[destination.clone()].copy_from_slice(&bytes[first..at]);
        baseline.gpu.write(destination, &bytes[first..at])?;
    }
    Ok(())
}

fn append_upload(
    uploads: &mut Vec<vk::BufferUpload>,
    offset: u64,
    bytes: &Arc<Vec<u8>>,
    range: Range<usize>,
) -> Result<(), Error> {
    let upload =
        vk::BufferUpload::from_shared(offset, bytes.clone(), range).map_err(Error::Renderer)?;
    if !uploads
        .last_mut()
        .is_some_and(|last| last.try_join(&upload))
    {
        uploads.push(upload);
    }
    Ok(())
}

fn report_owned_pages(bytes: usize) {
    if bytes == 0 {
        return;
    }
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    BYTES.fetch_add(bytes as u64, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: GPU-owned buffer prologues={calls} cpu_observation_bytes_avoided={}; fully covered sealed/accepted pages keep original CPU conflict proofs, no CPU input consumed",
            BYTES.load(Relaxed),
        );
    }
}

impl vk::BufferPublication for Shadow {
    fn touch(&self, offset: u64, size: u64) -> Result<(), vk::Error> {
        Shadow::touch(self, offset, size).map_err(|_| vk::Error::Memory)
    }
    fn prepare(&self, last: vk::Recorded) -> Result<Vec<vk::BufferUpload>, vk::Error> {
        let mut state = self.state.lock().map_err(|_| vk::Error::Device)?;
        if state.faulted {
            return Err(vk::Error::Device);
        }
        let uploads = self.prepare_inner(&mut state).map_err(|error| {
            state.faulted = true;
            self.faulted
                .store(true, std::sync::atomic::Ordering::Release);
            eprintln!(
                "nvn: shadow preparation failed for pool {}: {error:?}",
                self.span.serial
            );
            vk::Error::Memory
        })?;
        if !uploads.is_empty() {
            let cuts: Vec<_> = uploads
                .iter()
                .map(|upload| upload.offset as usize..upload.offset as usize + upload.bytes().len())
                .collect();
            state.copies.record(&cuts).map_err(|_| vk::Error::Memory)?;
            self.note_source_change().map_err(|_| vk::Error::Memory)?;
            Self::invalidate_resident(&mut state, &cuts);
            state.prepared_uploads.push((
                last,
                uploads.len() as u64,
                uploads.iter().map(|u| u.bytes().len() as u64).sum(),
            ));
        }
        Ok(uploads)
    }
    fn sealed(&self, last: vk::Recorded) -> Result<(), vk::Error> {
        let mut state = self.state.lock().map_err(|_| vk::Error::Device)?;
        if state.faulted {
            return Err(vk::Error::Device);
        }
        for writer in &mut state.writers {
            if last.covers(writer.recorded) {
                writer.sealed = true;
            }
        }
        Ok(())
    }
    fn submitted(&self, batch: vk::SubmittedBatch) -> Result<(), vk::Error> {
        let mut state = self.state.lock().map_err(|_| vk::Error::Device)?;
        if state.faulted {
            return Err(vk::Error::Device);
        }
        for writer in &mut state.writers {
            if batch.covers(writer.recorded) {
                writer.submitted = true;
            }
        }
        for publication in state.publications.values_mut() {
            if batch.covers(publication.recorded) {
                publication.submitted = true;
            }
        }
        super::writers::coalesce_submitted(&mut state);
        for (recorded, copies, bytes) in std::mem::take(&mut state.prepared_uploads) {
            if batch.covers(recorded) {
                crate::native::replay::textures::traffic::shadow_uploads(
                    batch.submitted(),
                    copies,
                    bytes,
                );
            } else {
                state.prepared_uploads.push((recorded, copies, bytes));
            }
        }
        Ok(())
    }
}
