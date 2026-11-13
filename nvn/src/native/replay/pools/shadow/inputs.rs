//! Input-copy baselines belong to their publication, never an older ticket.
use super::*;

impl Seed {
    pub(super) fn slice(&self, lo: usize, hi: usize) -> Self {
        Self {
            range: lo..hi,
            bytes: self.bytes.clone(),
            offset: self.offset + lo - self.range.start,
            input_generation: self.input_generation,
            write_generation: self.write_generation,
        }
    }
}

impl Shadow {
    /// An already-recorded native reconstruction supplies these bytes after
    /// this submission's CPU prologue. It is not a CPU comparison baseline.
    pub(in crate::native::replay) fn seed_gpu_input(
        &self,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.gpu_inputs.push(range);
        Ok(())
    }

    pub(super) fn prepare_unclaimed_inputs(&self, state: &mut State) -> Result<(), Error> {
        if state.seeded_inputs.is_empty() {
            return Ok(());
        }
        // This is a temporary intersection index under the same Shadow lock,
        // not a replacement for per-publication seeds or writer ownership.
        let mut occupied: Vec<_> = state
            .writers
            .iter()
            .map(|writer| writer.range.clone())
            .chain(state.publications.values().map(|p| p.range.clone()))
            .collect();
        union(&mut occupied);
        let mut ready = Vec::new();
        let mut pending = Vec::new();
        for seed in std::mem::take(&mut state.seeded_inputs) {
            let at = occupied.partition_point(|range| range.end <= seed.range.start);
            if occupied
                .get(at)
                .is_some_and(|range| range.start < seed.range.end)
            {
                pending.push(seed);
            } else {
                ready.push(seed);
            }
        }
        state.seeded_inputs = pending;
        // Readonly users may never have a canonical publication. Once input
        // pages exist, retain their GPU baseline, not whole historical capture
        // Arcs pinned by tiny vertex slices. No older writer can observe this
        // baseline: overlapping pending writers/publications stayed above.
        self.apply_seeded_inputs(state, &ready)
    }

    pub(super) fn take_seeded_inputs(state: &mut State, range: &Range<usize>) -> Vec<Seed> {
        let mut selected = Vec::new();
        let mut remaining = Vec::new();
        for seed in std::mem::take(&mut state.seeded_inputs) {
            let lo = range.start.max(seed.range.start);
            let hi = range.end.min(seed.range.end);
            if lo >= hi {
                remaining.push(seed);
                continue;
            }
            if seed.range.start < lo {
                remaining.push(seed.slice(seed.range.start, lo));
            }
            selected.push(seed.slice(lo, hi));
            if hi < seed.range.end {
                remaining.push(seed.slice(hi, seed.range.end));
            }
        }
        state.seeded_inputs = remaining;
        selected
    }

    pub(super) fn apply_seeded_inputs(
        &self,
        state: &mut State,
        seeds: &[Seed],
    ) -> Result<(), Error> {
        let mut reused = (0u64, 0u64);
        for seed in seeds {
            let end = seed
                .offset
                .checked_add(seed.range.len())
                .ok_or(Error::Argument)?;
            let bytes = seed.bytes.get(seed.offset..end).ok_or(Error::Argument)?;
            let mut copied = 0;
            while copied < bytes.len() {
                let at = seed.range.start + copied;
                let page = self.page_start(at);
                let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                let lo = at - page;
                let remaining = baseline
                    .gpu
                    .len()
                    .checked_sub(lo)
                    .filter(|remaining| *remaining != 0)
                    .ok_or_else(|| {
                        Error::Argument
                            .context("queued input exceeds its initialized GPU baseline page")
                    })?;
                let size = remaining.min(bytes.len() - copied);
                if baseline
                    .gpu
                    .copy_seed(lo, &seed.bytes, seed.offset + copied, size)?
                {
                    reused.0 += 1;
                    reused.1 += size as u64;
                }
                copied += size;
            }
        }
        // Canonical bytes/proofs remain real CPU state. Seeding queued input
        // was not a guest GPU store. Apply only at this physical publication:
        // earlier tickets must compare against their own previous GPU baseline.
        report_seed_reuse(reused);
        Ok(())
    }
}

fn report_seed_reuse((pieces, bytes): (u64, u64)) {
    if pieces == 0 {
        return;
    }
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static PIECES: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    PIECES.fetch_add(pieces, Relaxed);
    BYTES.fetch_add(bytes, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: GPU comparison seed copy reuse calls={calls} pieces={} bytes={}; exact live immutable payload/range, weak witnesses, no CPU/GPU ownership or capture reuse",
            PIECES.load(Relaxed),
            BYTES.load(Relaxed),
        );
    }
}
