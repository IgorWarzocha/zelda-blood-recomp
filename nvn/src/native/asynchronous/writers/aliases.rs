//! One canonical predecessor registry, indexed by CPU aliases and backing bytes.
use super::*;

#[derive(Default)]
pub(super) struct Publications {
    all: AliasIntervals,
    images: AliasIntervals,
}

#[derive(Default)]
pub(super) struct AliasIntervals {
    cpu: intervals::Intervals,
    physical: HashMap<u64, intervals::Intervals>,
}

impl Publications {
    pub(super) fn extend_cpu_ranges(&self, output: &mut Vec<(u64, u64)>) {
        self.all.cpu.extend_ranges(output);
    }

    pub(super) fn begin(&mut self, epoch: u64) {
        self.all.cpu.begin(epoch);
    }
    pub(super) fn insert(&mut self, epoch: u64, start: u64, end: u64) {
        self.all.cpu.insert(epoch, start, end);
    }
    pub(super) fn latest(
        &self,
        ranges: impl IntoIterator<Item = (u64, u64)>,
        excluded: Option<u64>,
    ) -> Option<u64> {
        self.all.cpu.latest(ranges, excluded)
    }
    pub(super) fn release_epoch(&mut self, epoch: u64) {
        self.all.release_epoch(epoch);
        self.images.release_epoch(epoch);
    }
}

impl AliasIntervals {
    pub(super) fn release_epoch(&mut self, epoch: u64) {
        self.cpu.release_epoch(epoch);
        self.physical.retain(|_, intervals| {
            intervals.release_epoch(epoch);
            intervals.has_other_epoch(None)
        });
    }
    pub(super) fn insert_spans(&mut self, epoch: u64, spans: &[Span]) {
        for span in spans {
            self.physical.entry(span.serial).or_default().insert(
                epoch,
                span.offset,
                span.offset + span.size,
            );
            if let Some(address) = span.cpu_address {
                self.cpu.insert(epoch, address, address + span.size);
            }
        }
    }
    pub(super) fn predecessor(&self, spans: &[Span], excluded: Option<u64>) -> Option<u64> {
        let mut latest = self.cpu.latest(
            spans
                .iter()
                .filter_map(|span| span.cpu_address.map(|base| (base, base + span.size))),
            excluded,
        );
        for span in spans {
            if let Some(intervals) = self.physical.get(&span.serial) {
                let epoch = intervals.latest([(span.offset, span.offset + span.size)], excluded);
                latest = latest.max(epoch);
            }
        }
        latest
    }

    pub(super) fn cpu_predecessor(
        &self,
        ranges: impl IntoIterator<Item = (u64, u64)>,
    ) -> Option<u64> {
        self.cpu.latest(ranges, None)
    }

    pub(super) fn extend_cpu_ranges(&self, ranges: &mut Vec<(u64, u64)>) {
        self.cpu.extend_ranges(ranges);
    }
}

impl Runtime {
    pub(in crate::native) fn register_canonical_publications(
        &self,
        epoch: ReplayEpoch,
        spans: &[Span],
        images: &[Span],
    ) -> Result<(), Error> {
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        writers.publications.all.insert_spans(epoch.0, spans);
        writers.publications.images.insert_spans(epoch.0, images);
        Ok(())
    }

    pub(in crate::native) fn canonical_consumer_boundary(
        &self,
        spans: &[Span],
        can_suspend: bool,
    ) -> Result<(), Error> {
        self.publication_consumer_boundary(spans, can_suspend, false)
    }

    pub(in crate::native) fn canonical_image_consumer_boundary(
        &self,
        spans: &[Span],
        can_suspend: bool,
    ) -> Result<(), Error> {
        self.publication_consumer_boundary(spans, can_suspend, true)
    }

    fn publication_consumer_boundary(
        &self,
        spans: &[Span],
        can_suspend: bool,
        images_only: bool,
    ) -> Result<(), Error> {
        let coordinator = &self.asynchronous.writers;
        let mut writers = coordinator.lock()?;
        loop {
            writers.healthy()?;
            // A CPU visibility loan can borrow its prerequisite's renderer;
            // that does not make the producer's immutable publication its own.
            let excluded = self
                .replay_recording
                .then_some(writers.active)
                .flatten()
                .map(|epoch| epoch.0);
            let index = if images_only {
                &writers.publications.images
            } else {
                &writers.publications.all
            };
            let Some(epoch) = index.predecessor(spans, excluded) else {
                return Ok(());
            };
            if can_suspend {
                if images_only {
                    report_image_dependency(epoch);
                }
                return Err(Error::blocked_on_replay(ReplayEpoch(epoch)));
            }
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
        }
    }
}

fn report_image_dependency(epoch: u64) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static DEPENDENCIES: AtomicU64 = AtomicU64::new(0);
    let count = DEPENDENCIES.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: native buffer image-publication dependencies={count} epoch={epoch}; exact backing/CPU aliases before native consumer, same-buffer GPU results remain queue ordered"
        );
    }
}
