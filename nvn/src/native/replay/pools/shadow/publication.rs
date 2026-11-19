//! Touched CPU pages seed this body without overwriting earlier sealed producers.
use super::baseline::{Bytes, Cause, Traffic};
use super::canonical_input::{Counts, intersects};
use super::{Arc, BackingLease, Baseline, Error, Shadow, State, union};
use std::ops::Range;

impl Shadow {
    fn prepare_inner(&self, state: &mut State) -> Result<Vec<vk::BufferUpload>, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "buffer-prologue",
            "owned-page-selection",
        );
        timing.resource(self.span.serial, self.span.size);
        let touched = state.touched.take();
        let reads = state.entry_inputs.take_reads();
        state.input_generation = state
            .input_generation
            .checked_add(1)
            .ok_or(Error::Argument)?;
        let mut uploads = Vec::new();
        // CPU comparison observes complete touched pages. Select all original
        // sealed owners crossing those pages, including neighbouring bytes,
        // without collecting every retained writer in the allocation.
        let candidates = self.page_envelopes(touched.iter().chain(&reads).cloned());
        let mut owned: Vec<_> = state
            .writers
            .matching(candidates)
            .into_iter()
            .map(|id| state.writers.get(id))
            .filter(|w| w.sealed || w.submitted)
            .map(|w| w.range.clone())
            .collect();
        union(&mut owned);
        let plan = self.input_pages(state, touched, reads, &owned);
        report_owned_pages(plan.skipped_owned);
        // Fully owned pages consume no CPU bytes in this prologue. Keep their
        // ORIGINAL ownership proof: publication still detects illegal native
        // stores, including ABA. Queued CPU copies retain their own seeds.
        let mut blocked = owned;
        blocked.extend(std::mem::take(&mut state.gpu_inputs));
        state.queued_inputs.block_prologue(&mut blocked);
        union(&mut blocked);
        timing.advance("CPU-page-observation");
        if let BackingLease::Physical(storage) = &self.backing {
            let storage = storage.lock().map_err(|_| Error::Argument)?;
            self.prepare_physical_comparison(&storage, state, &plan, &blocked, &mut uploads)?;
        } else {
            self.prepare_guest_comparison(state, &plan, &blocked, &mut uploads)?;
        }
        timing.advance("input-baselines-and-ownership");
        self.prepare_unclaimed_inputs(state)?;
        if matches!(self.backing, BackingLease::Guest { .. }) {
            // Only pages missing a frozen proof need a new assignment. The
            // interval index contains no proof and cannot refresh an old one.
            for range in plan.ownership {
                let mut lo = range.start;
                while lo < range.end {
                    let page = self.page_start(lo);
                    let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                    if baseline.ownership_proof.is_none() {
                        baseline.ownership_proof = Some(baseline.proof.clone().ok_or_else(|| {
                            Error::Unsupported("asynchronous canonical GPU writer requires native CPU write observation".into())
                        })?);
                        state
                            .page_index
                            .ownership
                            .insert(page..page + baseline.canonical.len());
                    }
                    lo = (page + baseline.canonical.len()).min(range.end);
                }
            }
            // Protected queued bytes did not consume this observation's CPU
            // value. Leave their independent frozen writer proofs intact.
            let protected = state.queued_inputs.ranges().to_vec();
            self.invalidate_page_observations(state, &protected);
        }
        Ok(uploads)
    }

    fn prepare_guest_comparison(
        &self,
        state: &mut State,
        plan: &super::pages::Plan,
        blocked: &[Range<usize>],
        uploads: &mut Vec<vk::BufferUpload>,
    ) -> Result<(), Error> {
        let mut observation = ::memory::CpuWriteObservation::default();
        if !plan.reads.is_empty()
            && let BackingLease::Guest { memory, base, .. } = &self.backing
        {
            let mut coverage = plan.reads.clone();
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
        let mut counts = Counts::default();
        let mut traffic = Traffic::default();
        let mut pages = self.pages_to_read(
            state,
            self.iter_pages(&plan.reads),
            &plan.ownership,
            blocked,
            &mut observation,
            &mut counts,
        )?;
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
            let bytes = Arc::new(
                self.backing
                    .read_guest_comparison(start as u64, end - start)?,
            );
            for page in &mut pages[first..at] {
                let next_proof = page.proof.take();
                let range = &page.range;
                let unblocked = !intersects(range, blocked);
                let source = page.source.take();
                let current = &bytes[range.start - start..range.end - start];
                state
                    .page_index
                    .observation(range.clone(), next_proof.is_some());
                let Some(baseline) = state.pages.get_mut(&range.start) else {
                    // Initialize only actually exposed pages, never allocation
                    // holes. Equal initial values share bytes; each comparison
                    // detaches before its own mutation, with independent proofs.
                    let (canonical, gpu) = Bytes::equal_pair(current.to_vec());
                    let mut baseline = Baseline {
                        canonical,
                        canonical_input: None,
                        gpu,
                        proof: next_proof,
                        ownership_proof: None,
                    };
                    counts.established += u64::from(baseline.remember_canonical_input(source));
                    state.pages.insert(range.start, baseline);
                    state.page_index.complete.insert(range.clone());
                    for part in uncovered(range.clone(), blocked) {
                        append_upload(
                            uploads,
                            part.start as u64,
                            &bytes,
                            part.start - start..part.end - start,
                        )?;
                    }
                    continue;
                };
                baseline.proof = next_proof;
                for part in uncovered(range.clone(), blocked) {
                    copy_changed(
                        baseline,
                        &bytes,
                        start,
                        range.start,
                        part,
                        uploads,
                        &mut traffic,
                    )?;
                }
                let fresh_writer =
                    baseline.ownership_proof.is_none() && intersects(range, &plan.ownership);
                if fresh_writer {
                    // A fresh writer proof witnesses this CPU capture, not the
                    // older canonical bytes hidden by a queued/private input.
                    // Preserve its GPU comparison and actual protected copy.
                    // Existing writers keep their original canonical witness.
                    if &baseline.canonical[..] != current {
                        report_new_witness(self.span.serial, range.start);
                        baseline
                            .canonical
                            .write(0..current.len(), current, &mut traffic)?;
                    }
                }
                // Only complete equality can name this incoming read. Protected
                // holes may retain a different original canonical witness.
                if fresh_writer || unblocked {
                    counts.established += u64::from(baseline.remember_canonical_input(source));
                }
            }
        }
        counts.report();
        traffic.report(Cause::Prologue);
        Ok(())
    }
}

fn report_new_witness(backing: u64, page: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: fresh writer canonical witnesses={count} backing={backing} page={page:#x}; current CPU capture paired with new ownership proof, protected GPU baseline unchanged"
        );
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

pub(super) fn copy_changed(
    baseline: &mut Baseline,
    current: &Arc<Vec<u8>>,
    captured_base: usize,
    base: usize,
    range: Range<usize>,
    uploads: &mut Vec<vk::BufferUpload>,
    traffic: &mut Traffic,
) -> Result<(), Error> {
    let part = range.start - base..range.end - base;
    let source = range.start - captured_base..range.end - captured_base;
    let bytes = &current[source.clone()];
    if bytes == &baseline.canonical[part.clone()] {
        return Ok(());
    }
    // Keep page proofs and ownership holes intact. Trim unchanged edge sectors,
    // but copy interior gaps in this already-unowned range together: fragmenting
    // one page amplifies residency, version-map and Vulkan copy-region work.
    const SECTOR: usize = 256;
    let mut first = 0;
    while first < bytes.len() {
        let end = (first + SECTOR).min(bytes.len());
        if bytes[first..end] != baseline.canonical[part.start + first..part.start + end] {
            break;
        }
        first = end;
    }
    let mut end = bytes.len();
    while end > first {
        let start = (end - 1) / SECTOR * SECTOR;
        if bytes[start..end] != baseline.canonical[part.start + start..part.start + end] {
            break;
        }
        end = start;
    }
    append_upload(
        uploads,
        (range.start + first) as u64,
        current,
        source.start + first..source.start + end,
    )?;
    let destination = part.start + first..part.start + end;
    baseline
        .canonical
        .write(destination.clone(), &bytes[first..end], traffic)?;
    baseline
        .gpu
        .write(destination, &bytes[first..end], traffic)?;
    Ok(())
}

pub(super) fn append_upload(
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
    fn overwrite(&self, offset: u64, size: u64) -> Result<(), vk::Error> {
        Shadow::overwrite(self, offset, size).map_err(|_| vk::Error::Memory)
    }
    fn overwrite_ranges(&self, ranges: &[(u64, u64)]) -> Result<(), vk::Error> {
        Shadow::overwrite_ranges(self, ranges).map_err(|_| vk::Error::Memory)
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
        state.writers.seal(last);
        Ok(())
    }
    fn submitted(&self, batch: vk::SubmittedBatch) -> Result<(), vk::Error> {
        let mut state = self.state.lock().map_err(|_| vk::Error::Device)?;
        if state.faulted {
            return Err(vk::Error::Device);
        }
        state.writers.submit(batch);
        let State {
            publications,
            unsubmitted_publications,
            prepared_uploads,
            ..
        } = &mut *state;
        unsubmitted_publications.retain(|id| {
            let publication = publications
                .get_mut(id)
                .expect("pending publication is live");
            if batch.covers(publication.recorded) {
                publication.submitted = true;
                false
            } else {
                true
            }
        });
        prepared_uploads.retain(|&(recorded, copies, bytes)| {
            if batch.covers(recorded) {
                crate::native::replay::textures::traffic::shadow_uploads(
                    batch.submitted(),
                    copies,
                    bytes,
                );
                false
            } else {
                true
            }
        });
        Ok(())
    }
}
