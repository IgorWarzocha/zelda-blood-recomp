//! Input-copy baselines belong to their publication, never an older ticket.
use super::*;
use crate::native::asynchronous::CapturedInputPart;

impl Seed {
    fn slice(&self, lo: usize, hi: usize) -> Self {
        Self {
            range: lo..hi,
            bytes: self.bytes.clone(),
            offset: self.offset + lo - self.range.start,
        }
    }
}

impl Shadow {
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
        state.seeded_inputs.push(Seed {
            range,
            bytes: part.bytes,
            offset: part.offset,
        });
        Ok(())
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
