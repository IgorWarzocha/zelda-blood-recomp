//! Initial CPU values belong only to reads before an ordered body overwrite.
use super::{Error, Range, Shadow, State, publication::uncovered, union};

#[derive(Default)]
pub(super) struct Inputs {
    reads: Vec<Range<usize>>,
    overwrites: Vec<Range<usize>>,
}

impl Inputs {
    fn touch(&mut self, range: Range<usize>, protected: &[Range<usize>]) {
        // A copied/resident source is authoritative when this read records.
        // Later copies cannot erase an earlier read's initial-value request.
        for part in uncovered(range, &self.overwrites) {
            self.reads.extend(uncovered(part, protected));
        }
        if self.reads.len() >= 64 {
            union(&mut self.reads);
        }
    }

    fn overwrite(&mut self, range: Range<usize>) {
        self.overwrites.push(range);
        union(&mut self.overwrites);
    }

    pub(super) fn take_reads(&mut self) -> Vec<Range<usize>> {
        // The prologue freezes one physical body's entry. Later bodies must
        // obtain their own source proof, including a still-live prefix scope.
        self.overwrites.clear();
        let mut reads = std::mem::take(&mut self.reads);
        union(&mut reads);
        reads
    }
}

impl Shadow {
    pub(super) fn touch(&self, offset: u64, size: u64) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let State {
            entry_inputs,
            queued_inputs,
            ..
        } = &mut *state;
        entry_inputs.touch(range.clone(), queued_inputs.ranges());
        record_touch(&mut state, range);
        Ok(())
    }

    pub(super) fn overwrite(&self, offset: u64, size: u64) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.entry_inputs.overwrite(range.clone());
        // First-use pages and later real writers still need full comparison
        // baselines. A copy is neither a guest store nor an ownership proof.
        record_touch(&mut state, range);
        Ok(())
    }
}

fn record_touch(state: &mut State, range: Range<usize>) {
    state.touched.push(range);
    if state.touched.len() >= 64 {
        union(&mut state.touched);
    }
}

pub(super) fn select_pages(
    state: &State,
    mut pages: Vec<Range<usize>>,
    reads: Vec<Range<usize>>,
    owned: &[Range<usize>],
) -> (Vec<Range<usize>>, usize) {
    let mut needed: Vec<_> = reads
        .into_iter()
        .flat_map(|range| uncovered(range, owned))
        .collect();
    union(&mut needed);
    let mut writers: Vec<_> = state
        .writers
        .iter()
        .filter(|writer| !writer.submitted)
        .map(|writer| writer.range.clone())
        .collect();
    union(&mut writers);
    let (mut owned_at, mut needed_at, mut writer_at) = (0, 0, 0);
    let mut skipped_owned = 0;
    pages.retain(|range| {
        let Some(baseline) = state
            .pages
            .get(&range.start)
            .filter(|baseline| baseline.canonical.len() == range.len())
        else {
            return true;
        };
        while owned_at < owned.len() && owned[owned_at].end <= range.start {
            owned_at += 1;
        }
        if baseline.ownership_proof.is_some()
            && owned
                .get(owned_at)
                .is_some_and(|owner| owner.start <= range.start && range.end <= owner.end)
        {
            skipped_owned += range.len();
            return false;
        }
        while writer_at < writers.len() && writers[writer_at].end <= range.start {
            writer_at += 1;
        }
        while needed_at < needed.len() && needed[needed_at].end <= range.start {
            needed_at += 1;
        }
        // No CPU byte is consumed when all reads already have an ordered
        // producer. Leave both old CPU proofs untouched; do not acknowledge
        // current canonical bytes merely because a later body copied inputs.
        let ownership = baseline.ownership_proof.is_none()
            && writers
                .get(writer_at)
                .is_some_and(|writer| writer.start < range.end);
        let input = needed
            .get(needed_at)
            .is_some_and(|read| read.start < range.end);
        ownership || input
    });
    (pages, skipped_owned)
}
