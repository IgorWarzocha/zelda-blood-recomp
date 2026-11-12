//! Input-copy baselines belong to their publication, never an older ticket.
use super::*;
use crate::native::asynchronous::CapturedInputPart;

impl Seed {
    fn slice(&self, lo: usize, hi: usize) -> Self {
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

    pub(in crate::native::replay) fn input_seeded_in_body(
        &self,
        offset: u64,
        part: &CapturedInputPart,
    ) -> Result<bool, Error> {
        let range = self.range(offset, part.output.end - part.output.start)?;
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // An earlier pending writer does not invalidate a copy recorded after
        // it. A new actual writer or CPU publication prologue does. Track this
        // independently of writer coalescing and completion retirement.
        let mut at = range.start;
        while at < range.end {
            let next = state
                .seeded_inputs
                .iter()
                .filter(|seed| {
                    seed.range.start <= at
                        && at < seed.range.end
                        && Arc::ptr_eq(&seed.bytes, &part.bytes)
                        && seed.input_generation == state.input_generation
                        && seed.write_generation == state.write_generation
                        && seed.offset.checked_add(at - seed.range.start)
                            == part.offset.checked_add(at - range.start)
                })
                .map(|seed| seed.range.end)
                .max();
            let Some(next) = next else { return Ok(false) };
            at = next.min(range.end);
        }
        Ok(true)
    }

    pub(in crate::native::replay) fn seed_input(
        &self,
        offset: u64,
        part: CapturedInputPart,
    ) -> Result<(), Error> {
        let range = self.range(offset, part.output.end - part.output.start)?;
        if part
            .offset
            .checked_add(range.len())
            .is_none_or(|end| end > part.bytes.len())
        {
            return Err(Error::Argument);
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if state.seeded_inputs.iter().any(|old| {
            old.range == range
                && old.offset == part.offset
                && Arc::ptr_eq(&old.bytes, &part.bytes)
                && old.input_generation == state.input_generation
                && old.write_generation == state.write_generation
        }) {
            return Ok(());
        }
        let mut retained = Vec::new();
        for old in std::mem::take(&mut state.seeded_inputs) {
            let lo = old.range.start.max(range.start);
            let hi = old.range.end.min(range.end);
            if lo >= hi {
                retained.push(old);
                continue;
            }
            if old.range.start < lo {
                retained.push(old.slice(old.range.start, lo));
            }
            if hi < old.range.end {
                retained.push(old.slice(hi, old.range.end));
            }
        }
        let input_generation = state.input_generation;
        let write_generation = state.write_generation;
        retained.push(Seed {
            range,
            bytes: part.bytes,
            offset: part.offset,
            input_generation,
            write_generation,
        });
        state.seeded_inputs = retained;
        Ok(())
    }

    pub(super) fn prepare_unclaimed_inputs(&self, state: &mut State) -> Result<(), Error> {
        let mut ready = Vec::new();
        let mut pending = Vec::new();
        for seed in std::mem::take(&mut state.seeded_inputs) {
            let overlaps =
                |range: &Range<usize>| range.start < seed.range.end && seed.range.start < range.end;
            if state.writers.iter().any(|w| overlaps(&w.range))
                || state.publications.values().any(|p| overlaps(&p.range))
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
        for seed in seeds {
            let bytes = seed
                .bytes
                .get(seed.offset..seed.offset + seed.range.len())
                .ok_or(Error::Argument)?;
            let mut copied = 0;
            while copied < bytes.len() {
                let at = seed.range.start + copied;
                let page = self.page_start(at);
                let baseline = state.pages.get_mut(&page).ok_or(Error::Argument)?;
                let lo = at - page;
                let size = (baseline.gpu.len() - lo).min(bytes.len() - copied);
                baseline.gpu[lo..lo + size].copy_from_slice(&bytes[copied..copied + size]);
                copied += size;
            }
        }
        // Canonical bytes/proofs remain real CPU state. Seeding queued input
        // was not a guest GPU store. Apply only at this physical publication:
        // earlier tickets must compare against their own previous GPU baseline.
        Ok(())
    }
}
