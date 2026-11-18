//! Input-copy baselines belong to their publication, never an older ticket.
use super::baseline::{Adoption, Cause, Traffic};
use super::*;

impl Seed {
    pub(super) fn slice(&self, lo: usize, hi: usize) -> Self {
        Self {
            range: lo..hi,
            bytes: self.bytes.clone(),
            offset: self.offset + lo - self.range.start,
            input_generation: self.input_generation,
            copy_version: self.copy_version,
            write_generation: self.write_generation,
            authority: self.authority.clone(),
        }
    }
}

impl Shadow {
    pub(super) fn prepare_unclaimed_inputs(&self, state: &mut State) -> Result<(), Error> {
        let Some(extent) = state.seeded_inputs.extent() else {
            return Ok(());
        };
        // This is a temporary intersection index under the same Shadow lock,
        // not a replacement for per-publication seeds or writer ownership.
        let clip = |range: &Range<usize>| {
            let lo = range.start.max(extent.start);
            let hi = range.end.min(extent.end);
            (lo < hi).then_some(lo..hi)
        };
        let mut occupied = Vec::new();
        if state.writers.len() > 8 {
            occupied.extend(
                state
                    .writer_index
                    .overlapping(&state.writers, extent.clone())
                    .filter_map(|writer| clip(&writer.range)),
            );
        } else {
            occupied.extend(
                state
                    .writers
                    .iter()
                    .filter_map(|writer| clip(&writer.range)),
            );
        }
        occupied.extend(
            state
                .publications
                .values()
                .filter_map(|publication| clip(&publication.range)),
        );
        union(&mut occupied);
        let ready = state.seeded_inputs.take_unclaimed(&occupied);
        // Readonly users may never have a canonical publication. Once input
        // pages exist, retain their GPU baseline, not whole historical capture
        // Arcs pinned by tiny vertex slices. No older writer can observe this
        // baseline: overlapping pending writers/publications stayed above.
        self.apply_seeded_inputs(state, &ready, Cause::ReadySeed)?;
        state.retain_compacted_inputs(&ready)
    }

    pub(super) fn take_seeded_inputs(state: &mut State, range: &Range<usize>) -> Vec<Seed> {
        state.seeded_inputs.take(range)
    }

    pub(super) fn apply_seeded_inputs(
        &self,
        state: &mut State,
        seeds: &[Seed],
        cause: Cause,
    ) -> Result<(), Error> {
        let mut reused = (0u64, 0u64);
        let mut traffic = Traffic::default();
        for seed in seeds {
            let end = seed
                .offset
                .checked_add(seed.range.len())
                .ok_or(Error::Argument)?;
            if end > seed.bytes.len() {
                return Err(Error::Argument);
            }
            let gpu_source = match &seed.authority {
                SeedAuthority::QueuedCopy => &seed.bytes,
                SeedAuthority::ImageProducer(source) => {
                    state.physical_inputs.invalidate(&seed.range);
                    &source.gpu_baseline
                }
            };
            let mut canonical_adoption = Adoption::default();
            let mut gpu_adoption = match seed.authority {
                SeedAuthority::QueuedCopy => Adoption::dense_seed(seed.range.len()),
                _ => Adoption::default(),
            };
            let mut copied = 0;
            while copied < seed.range.len() {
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
                let size = remaining.min(seed.range.len() - copied);
                if matches!(seed.authority, SeedAuthority::ImageProducer(_)) {
                    baseline.canonical.copy_seed(
                        lo,
                        &seed.bytes,
                        seed.offset + copied,
                        size,
                        &mut canonical_adoption,
                        &mut traffic,
                    )?;
                }
                if baseline.gpu.copy_seed(
                    lo,
                    gpu_source,
                    seed.offset + copied,
                    size,
                    &mut gpu_adoption,
                    &mut traffic,
                )? {
                    reused.0 += 1;
                    reused.1 += size as u64;
                }
                copied += size;
            }
        }
        // CPU input copies change only the GPU comparison. A transferred image
        // producer carries its own ORIGINAL canonical witness too. Apply both
        // only at its publication, never across an earlier immutable ticket.
        report_seed_reuse(reused);
        traffic.report(cause);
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
