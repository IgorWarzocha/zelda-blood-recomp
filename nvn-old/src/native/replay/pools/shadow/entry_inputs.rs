//! Initial CPU values belong only to reads before an ordered body overwrite.
use super::{Error, Range, Shadow, State, coverage::Ranges, publication::uncovered, union};

#[derive(Default)]
pub(super) struct Inputs {
    reads: Ranges,
    overwrites: Ranges,
}

impl Inputs {
    fn touch(&mut self, range: Range<usize>, protected: &[Range<usize>]) {
        // A copied/resident source is authoritative when this read records.
        // Later copies cannot erase an earlier read's initial-value request.
        let overwrites = self.overwrites.as_slice();
        if overwrites.is_empty() && protected.is_empty() {
            self.reads.insert(range);
            return;
        }
        if self.reads.covers(&range) {
            return;
        }
        for part in uncovered(range, overwrites) {
            for part in uncovered(part, protected) {
                self.reads.insert(part);
            }
        }
    }

    pub(super) fn take_reads(&mut self) -> Vec<Range<usize>> {
        // The prologue freezes one physical body's entry. Later bodies must
        // obtain their own source proof, including a still-live prefix scope.
        self.overwrites.clear();
        self.reads.take()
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
        state.touched.insert(range);
        Ok(())
    }

    pub(super) fn overwrite(&self, offset: u64, size: u64) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.entry_inputs.overwrites.insert(range.clone());
        state.touched.insert(range);
        Ok(())
    }

    pub(super) fn overwrite_ranges(&self, ranges: &[(u64, u64)]) -> Result<(), Error> {
        match ranges {
            [] => return Ok(()),
            &[(offset, size)] => return self.overwrite(offset, size),
            _ => {}
        }
        let count = ranges.len();
        let mut ranges = ranges
            .iter()
            .map(|&(offset, size)| self.range(offset, size))
            .collect::<Result<Vec<_>, _>>()?;
        ranges.retain(|range| !range.is_empty());
        union(&mut ranges);
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.entry_inputs.overwrites.extend_sorted(&ranges);
        // First-use pages and later real writers still need full comparison
        // baselines. The whole copy recorded before this callback; union its
        // exact destinations once without removing any earlier input read.
        state.touched.extend_sorted(&ranges);
        drop(state);
        report_overwrite_batch(count);
        Ok(())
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
            "nvn: recorded copy overwrite batches={batches} pieces={}; one owner lock per copy, exact holes and earlier reads retained",
            PIECES.load(Relaxed),
        );
    }
}
