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

    fn overwrite(&mut self, ranges: &[Range<usize>]) {
        self.overwrites.extend_from_slice(ranges);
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
        state.entry_inputs.overwrite(std::slice::from_ref(&range));
        record_touch(&mut state, range);
        Ok(())
    }

    pub(super) fn overwrite_ranges(&self, ranges: &[(u64, u64)]) -> Result<(), Error> {
        match ranges {
            [] => return Ok(()),
            &[(offset, size)] => return self.overwrite(offset, size),
            _ => {}
        }
        let ranges = ranges
            .iter()
            .map(|&(offset, size)| self.range(offset, size))
            .collect::<Result<Vec<_>, _>>()?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.entry_inputs.overwrite(&ranges);
        // First-use pages and later real writers still need full comparison
        // baselines. The whole copy recorded before this callback; union its
        // exact destinations once without removing any earlier input read.
        let count = ranges.len();
        state.touched.extend(ranges);
        if state.touched.len() >= 64 {
            union(&mut state.touched);
        }
        drop(state);
        report_overwrite_batch(count);
        Ok(())
    }
}

fn record_touch(state: &mut State, range: Range<usize>) {
    state.touched.push(range);
    if state.touched.len() >= 64 {
        union(&mut state.touched);
    }
}

fn report_overwrite_batch(pieces: usize) {
    if pieces < 2 {
        return;
    }
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static BATCHES: AtomicU64 = AtomicU64::new(0);
    static PIECES: AtomicU64 = AtomicU64::new(0);
    PIECES.fetch_add(pieces as u64, Relaxed);
    let batches = BATCHES.fetch_add(1, Relaxed) + 1;
    if batches.is_power_of_two() {
        eprintln!(
            "nvn: recorded copy overwrite batches={batches} pieces={}; one owner lock and range union per copy, exact holes and earlier reads retained",
            PIECES.load(Relaxed),
        );
    }
}
