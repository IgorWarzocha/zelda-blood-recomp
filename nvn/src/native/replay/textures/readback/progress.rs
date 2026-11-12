//! Ordered canonical generations and pending byte coverage.
use super::*;
#[derive(Clone, Copy)]
pub(in crate::native::replay::textures) struct Publication {
    pub generation: u64,
    pub image_generation: u64,
    pub epoch: Option<crate::native::ReplayEpoch>,
}

#[derive(Default)]
struct Pending {
    coverage: std::collections::BTreeMap<u64, std::sync::Arc<[std::ops::Range<usize>]>>,
    // Retain the last exact publication identity after completion races with
    // admission. No old payload or ownership ranges survive retirement here.
    latest: Option<Publication>,
}

#[derive(Default)]
pub(in crate::native::replay::textures) struct CanonicalProgress {
    queued: std::sync::atomic::AtomicU64,
    committed: std::sync::atomic::AtomicU64,
    pending: std::sync::Mutex<Pending>,
}
impl CanonicalProgress {
    pub(in crate::native::replay) fn published(&self, generation: u64) -> bool {
        self.committed.load(std::sync::atomic::Ordering::Acquire) >= generation
    }
    pub(in crate::native::replay::textures) fn pending(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        self.queued.load(Acquire) != self.committed.load(Acquire)
    }
    pub(super) fn next(
        &self,
        ranges: std::sync::Arc<[std::ops::Range<usize>]>,
        image_generation: u64,
        epoch: Option<crate::native::ReplayEpoch>,
    ) -> Result<u64, Error> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        let mut pending = self.pending.lock().map_err(|_| Error::Argument)?;
        let generation = self
            .queued
            .fetch_update(AcqRel, Acquire, |n| n.checked_add(1))
            .map(|n| n + 1)
            .map_err(|_| Error::Argument)?;
        pending.coverage.insert(generation, ranges);
        pending.latest = Some(Publication {
            generation,
            image_generation,
            epoch,
        });
        Ok(generation)
    }
    pub(in crate::native::replay::textures) fn latest(&self) -> Result<Option<Publication>, Error> {
        Ok(self.pending.lock().map_err(|_| Error::Argument)?.latest)
    }
    pub(in crate::native::replay::textures) fn conflicts(
        &self,
        expected: &[u8],
        current: &[u8],
    ) -> Result<bool, Error> {
        if expected.len() != current.len() {
            return Err(Error::Argument);
        }
        let pending = self.pending.lock().map_err(|_| Error::Argument)?;
        Ok(pending.coverage.values().any(|ranges| {
            ranges
                .iter()
                .any(|r| expected[r.clone()] != current[r.clone()])
        }))
    }
    pub(super) fn finish(&self, generation: u64) -> Result<(), Error> {
        let mut pending = self.pending.lock().map_err(|_| Error::Argument)?;
        if pending.coverage.remove(&generation).is_none() {
            return Err(Error::Argument);
        }
        self.committed
            .store(generation, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub(super) fn validate(&self, generation: u64) -> Result<(), Error> {
        if self
            .committed
            .load(std::sync::atomic::Ordering::Acquire)
            .checked_add(1)
            != Some(generation)
        {
            return Err(Error::Argument);
        }
        Ok(())
    }
}
