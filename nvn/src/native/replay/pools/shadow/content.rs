//! Physical input-copy revisions are not guest GPU writes or canonical releases.
use super::*;

#[derive(Default)]
pub(super) struct Copies {
    clock: u64,
    versions: crate::native::range_versions::Versions,
}

impl Copies {
    pub(super) fn snapshot(&self) -> crate::native::range_versions::Versions {
        self.versions.clone()
    }

    pub(super) fn record(&mut self, ranges: &[Range<usize>]) -> Result<(), Error> {
        if !ranges.is_empty() {
            self.clock = self.clock.checked_add(1).ok_or(Error::Argument)?;
            for range in ranges {
                self.versions
                    .write(range.start as u64, range.len() as u64, self.clock)?;
            }
        }
        Ok(())
    }
}

impl Shadow {
    pub(in crate::native::replay) fn input_copy_snapshot(
        &self,
    ) -> Result<crate::native::range_versions::Versions, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(state.copies.snapshot())
    }

    pub(super) fn note_source_change(&self) -> Result<(), Error> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        self.source_changes
            .try_update(AcqRel, Acquire, |old| old.checked_add(1))
            .map(|_| ())
            .map_err(|_| Error::Argument)
    }

    pub(in crate::native::replay) fn input_copy_version(
        &self,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        self.range(offset, size)?;
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.copies.versions.version(offset, size)
    }

    // The caller retains the original complete CPU-input proof and checks its
    // exact queued invalidation separately. Recheck physical copies and protect
    // this consumer's bytes together, without reconstructing or reseeding them.
    pub(in crate::native::replay) fn reuse_input_copy(
        &self,
        original: (u64, u64, u64),
        offset: u64,
        size: u64,
        scope: &InputScope,
    ) -> Result<bool, Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if state.copies.versions.version(original.0, original.1)? != original.2 {
            return Ok(false);
        }
        state.queued_inputs.protect(scope, &[range])?;
        Ok(true)
    }

    pub(in crate::native::replay) fn protect_gpu_read(
        &self,
        offset: u64,
        size: u64,
        scope: &InputScope,
    ) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // A new body's own producer still needs its initial CPU prologue.
        // Preserve older sealed bytes even if their writer retires before
        // this read's prologue is recorded; do not claim guest writer ownership.
        let mut cuts = state
            .writers
            .iter()
            .filter(|w| w.sealed || w.submitted)
            .filter_map(|w| {
                let lo = range.start.max(w.range.start);
                let hi = range.end.min(w.range.end);
                (lo < hi).then_some(lo..hi)
            })
            .collect();
        union(&mut cuts);
        state.queued_inputs.protect(scope, &cuts)
    }
}
