//! One recorded owner batch updates exact lineage and invalidates residency once.
use super::*;
use std::sync::atomic::{
    AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed},
};

impl Shadow {
    pub(in crate::native::replay::pools) fn record_writers(
        &self,
        ranges: &[Range<usize>],
        recorded: vk::Recorded,
        epoch: ReplayEpoch,
    ) -> Result<(), Error> {
        if ranges.len() <= 1 {
            return match ranges.first() {
                Some(range) => {
                    self.record_writer(range.start as u64, range.len() as u64, recorded, epoch)
                }
                None => Ok(()),
            };
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let count = u64::try_from(ranges.len()).map_err(|_| Error::Argument)?;
        if state.write_generation.checked_add(count).is_none() {
            // Retain the original successful-prefix behavior at clock overflow.
            drop(state);
            for range in ranges {
                self.record_writer(range.start as u64, range.len() as u64, recorded, epoch)?;
            }
            return Ok(());
        }
        let mut generation = state.write_generation;
        let mut updates = Vec::with_capacity(ranges.len());
        let mut previous_end = 0;
        for range in ranges {
            self.range(range.start as u64, range.len() as u64)?;
            if range.start >= range.end || range.start < previous_end {
                return Err(Error::Argument);
            }
            previous_end = range.end;
            generation += 1;
            updates.push((range.start as u64, range.end as u64, generation));
        }
        // Reserve the complete source revision before changing State. A load is
        // insufficient: completion can advance this registry-wide atomic too.
        // If it cannot fit, the original per-range path preserves its exact
        // installed prefix, including the writer whose notification fails.
        if self
            .source_changes
            .try_update(AcqRel, Acquire, |old| old.checked_add(count))
            .is_err()
        {
            drop(state);
            for range in ranges {
                self.record_writer(range.start as u64, range.len() as u64, recorded, epoch)?;
            }
            return Ok(());
        }
        // This method runs inside the exclusive Executor writer operation. The
        // only source_revision readers are its texture-preparation methods, so
        // none can pair the reserved revision with pre-batch State. Other Shadow
        // readers take this same lock, retained until installation is complete.
        // All fallible geometry checks precede the reservation.
        // Every original interval keeps the version the per-range path assigned.
        // The sorted batch changes no zero gap, prior snapshot or writer ticket.
        state.write_versions.write_sorted(&updates)?;
        state.write_generation = generation;
        Self::invalidate_resident(&mut state, ranges);
        state
            .writers
            .extend(ranges.iter().cloned().map(|range| Writer {
                range,
                recorded,
                epoch,
                sealed: false,
                submitted: false,
                publication: None,
            }));
        // Existing writer ordinals and ranges remain an indexable prefix.
        drop(state);
        observed(count);
        Ok(())
    }
}

fn observed(ranges: u64) {
    static BATCHES: AtomicU64 = AtomicU64::new(0);
    static RANGES: AtomicU64 = AtomicU64::new(0);
    static MAX_RANGES: AtomicU64 = AtomicU64::new(0);
    RANGES.fetch_add(ranges, Relaxed);
    MAX_RANGES.fetch_max(ranges, Relaxed);
    let batches = BATCHES.fetch_add(1, Relaxed) + 1;
    if batches.is_power_of_two() {
        eprintln!(
            "nvn: native buffer writer batches batches={batches} ranges={} max_batch_ranges={}; exact original per-range versions and writers, one resident invalidation per owner batch, no completion inferred",
            RANGES.load(Relaxed),
            MAX_RANGES.load(Relaxed),
        );
    }
}
