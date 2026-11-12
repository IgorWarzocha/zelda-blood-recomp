//! Touched CPU pages are staged before the body; only submitted writers block inputs.
use super::{BackingLease, Baseline, Error, Shadow, State, union};
use std::ops::Range;

impl Shadow {
    fn prepare_inner(&self, state: &mut State) -> Result<Vec<vk::BufferUpload>, Error> {
        if self.canonical {
            // Queue submission publishes host writes to these coherent imported
            // pages. No snapshots, watch harvesting or RAM-to-itself uploads.
            // Writer/admission and captured-uniform masks remain authoritative.
            state.touched.clear();
            return Ok(Vec::new());
        }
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
        let mut blocked: Vec<_> = state
            .writers
            .iter()
            .filter(|w| w.submitted)
            .map(|w| w.range.clone())
            .collect();
        blocked.extend(std::mem::take(&mut state.gpu_inputs));
        union(&mut blocked);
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
        for range in pages {
            let mut next_proof = None;
            if let BackingLease::Guest { memory, base, .. } = &self.backing {
                let mut memory = memory.lock().map_err(|_| Error::Argument)?;
                if let Some(proof) = state
                    .pages
                    .get(&range.start)
                    .and_then(|page| page.proof.as_ref())
                {
                    if memory
                        .cpu_write_unchanged_observed(proof, &mut observation)
                        .map_err(|_| Error::Argument)?
                    {
                        continue;
                    }
                }
                if let Some(proof) = memory
                    .cpu_write_stamp_observed(
                        ::memory::GuestAddr::new(*base + range.start as u64),
                        range.len() as u64,
                        &mut observation,
                    )
                    .map_err(|_| Error::Argument)?
                {
                    next_proof = Some(proof);
                } else {
                    static REPORT: std::sync::Once = std::sync::Once::new();
                    REPORT.call_once(|| eprintln!("nvn: shadow CPU watch unavailable; comparing touched pages at each submission"));
                }
            }
            let current = self.backing.read(range.start as u64, range.len())?;
            let Some(baseline) = state.pages.get_mut(&range.start) else {
                // Unused allocation bytes have no invented contents or CPU
                // baseline. Initialize only the pages first actually exposed.
                state.pages.insert(
                    range.start,
                    Baseline {
                        canonical: current.clone(),
                        gpu: current.clone(),
                        proof: next_proof,
                        ownership_proof: None,
                    },
                );
                for part in uncovered(range.clone(), &blocked) {
                    append_upload(
                        &mut uploads,
                        part.start as u64,
                        &current[part.start - range.start..part.end - range.start],
                    );
                }
                continue;
            };
            baseline.proof = next_proof;
            for part in uncovered(range.clone(), &blocked) {
                copy_changed(baseline, &current, range.start, part, &mut uploads);
            }
        }
        self.prepare_unclaimed_inputs(state)?;
        if matches!(self.backing, BackingLease::Guest { .. }) {
            for writer in state.writers.iter().filter(|writer| !writer.submitted) {
                let mut lo = writer.range.start;
                while lo < writer.range.end {
                    let page = self.page_start(lo);
                    let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                    if baseline.ownership_proof.is_none() {
                        baseline.ownership_proof = Some(baseline.proof.clone().ok_or_else(|| {
                            Error::Unsupported("asynchronous canonical GPU writer requires native CPU write observation".into())
                        })?);
                    }
                    lo = (page + baseline.canonical.len()).min(writer.range.end);
                }
            }
        }
        Ok(uploads)
    }
}

pub(super) fn uncovered(range: Range<usize>, blocked: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut lo = range.start;
    let begin = blocked.partition_point(|r| r.end <= lo);
    for owner in blocked[begin..].iter().take_while(|r| r.start < range.end) {
        let hi = owner.start.min(range.end);
        if lo < hi {
            parts.push(lo..hi);
        }
        lo = lo.max(owner.end).min(range.end);
    }
    if lo < range.end {
        parts.push(lo..range.end);
    }
    parts
}

fn copy_changed(
    baseline: &mut Baseline,
    current: &[u8],
    base: usize,
    range: Range<usize>,
    uploads: &mut Vec<vk::BufferUpload>,
) {
    let part = range.start - base..range.end - base;
    let bytes = &current[part.clone()];
    if bytes != &baseline.canonical[part.clone()] {
        // Unowned bytes may be copied together; bytes belonging to submitted
        // producers were subtracted before this, including partial words.
        append_upload(uploads, range.start as u64, bytes);
        baseline.canonical[part.clone()].copy_from_slice(bytes);
        baseline.gpu[part].copy_from_slice(bytes);
    }
}

fn append_upload(uploads: &mut Vec<vk::BufferUpload>, offset: u64, bytes: &[u8]) {
    if let Some(last) = uploads
        .last_mut()
        .filter(|last| last.offset + last.bytes.len() as u64 == offset)
    {
        last.bytes.extend_from_slice(bytes);
    } else {
        uploads.push(vk::BufferUpload {
            offset,
            bytes: bytes.to_vec(),
        });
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
            state.prepared_uploads.push((
                last,
                uploads.len() as u64,
                uploads.iter().map(|u| u.bytes.len() as u64).sum(),
            ));
        }
        Ok(uploads)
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
