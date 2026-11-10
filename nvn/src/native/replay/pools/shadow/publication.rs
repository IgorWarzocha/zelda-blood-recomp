//! Touched CPU pages are staged before the body; only submitted writers block inputs.
use super::{BackingLease, Baseline, Error, Shadow, State, union};
use std::ops::Range;

impl Shadow {
    fn prepare_inner(&self, state: &mut State) -> Result<Vec<vk::BufferUpload>, Error> {
        if self.canonical {
            // Queue submission publishes host writes to these coherent imported
            // pages. No snapshots, watch harvesting or RAM-to-itself uploads.
            // Writer/admission and captured-uniform masks remain authoritative.
            if self.canonical_host.is_none() {
                state.touched.clear();
            }
            return Ok(Vec::new());
        }
        let mut touched = std::mem::take(&mut state.touched);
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
                append_upload(&mut uploads, range.start as u64, &current);
                continue;
            };
            baseline.proof = next_proof;
            let mut lo = range.start;
            for owner in blocked
                .iter()
                .filter(|owner| owner.start < range.end && range.start < owner.end)
            {
                let hi = owner.start.min(range.end);
                if lo < hi {
                    copy_changed(baseline, &current, range.start, lo..hi, &mut uploads);
                }
                lo = lo.max(owner.end).min(range.end);
            }
            if lo < range.end {
                copy_changed(baseline, &current, range.start, lo..range.end, &mut uploads);
            }
        }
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
    fn prepare(&self, _last: vk::Recorded) -> Result<Vec<vk::BufferUpload>, vk::Error> {
        let mut state = self.state.lock().map_err(|_| vk::Error::Device)?;
        if state.faulted {
            return Err(vk::Error::Device);
        }
        self.prepare_inner(&mut state).map_err(|error| {
            state.faulted = true;
            eprintln!(
                "nvn: shadow preparation failed for pool {}: {error:?}",
                self.span.serial
            );
            vk::Error::Memory
        })
    }
    fn prepare_gpu_copies(&self, _last: vk::Recorded) -> Result<Vec<(u64, u64, u64)>, vk::Error> {
        let Some(host) = self.canonical_host else {
            return Ok(Vec::new());
        };
        let mut state = self.state.lock().map_err(|_| vk::Error::Device)?;
        if state.faulted {
            return Err(vk::Error::Device);
        }
        let mut touched = std::mem::take(&mut state.touched);
        union(&mut touched);
        // Earlier submitted producers own these bytes, including frozen
        // releases not yet applied on the CPU. Never overwrite their VRAM.
        // This recording's writers still need their original pre-body inputs.
        let mut blocked = state
            .writers
            .iter()
            .filter(|writer| writer.submitted)
            .map(|writer| writer.range.clone())
            .collect();
        union(&mut blocked);
        let mut copies = Vec::new();
        for range in touched {
            let mut lo = range.start;
            for owner in blocked
                .iter()
                .filter(|owner| owner.start < range.end && range.start < owner.end)
            {
                let hi = owner.start.min(range.end);
                if lo < hi {
                    copies.push((host, lo as u64, (hi - lo) as u64));
                }
                lo = lo.max(owner.end).min(range.end);
            }
            if lo < range.end {
                copies.push((host, lo as u64, (range.end - lo) as u64));
            }
        }
        Ok(copies)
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
        Ok(())
    }
}
