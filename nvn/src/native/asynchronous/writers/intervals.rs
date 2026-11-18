//! Exact pending canonical ownership, indexed without discarding epoch history.
mod tree;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Intervals {
    epochs: BTreeMap<u64, Vec<(u64, u64)>>,
    tree: tree::Tree,
}

impl Intervals {
    pub(super) fn extend_ranges(&self, output: &mut Vec<(u64, u64)>) {
        output.extend(
            self.epochs
                .values()
                .flat_map(|ranges| ranges.iter().copied()),
        );
    }

    pub(super) fn begin(&mut self, epoch: u64) {
        self.epochs.entry(epoch).or_default();
    }

    pub(super) fn insert(&mut self, epoch: u64, start: u64, end: u64) {
        if start == end {
            return;
        }
        let ranges = self.epochs.entry(epoch).or_default();
        let first = ranges.partition_point(|&(_, hi)| hi < start);
        let contained = ranges
            .get(first)
            .is_some_and(|&(lo, hi)| lo <= start && end <= hi);
        observe_insert(contained);
        if contained {
            return;
        }
        let mut last = first;
        let mut lo = start;
        let mut hi = end;
        while let Some(&(a, b)) = ranges.get(last) {
            if a > hi {
                break;
            }
            lo = lo.min(a);
            hi = hi.max(b);
            last += 1;
        }
        for &(old, _) in &ranges[first..last] {
            self.tree.remove(old, epoch);
        }
        ranges.splice(first..last, [(lo, hi)]);
        self.tree.insert(lo, hi, epoch);
    }

    pub(super) fn latest(
        &self,
        ranges: impl IntoIterator<Item = (u64, u64)>,
        excluded: Option<u64>,
    ) -> Option<u64> {
        self.tree.latest(ranges, excluded)
    }

    /// Return complete owner envelopes, not clipped intersections. Image
    /// publication can touch every texel in each selected retained owner.
    pub(super) fn overlapping_ranges(&self, ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
        self.tree.overlapping_ranges(ranges)
    }

    pub(super) fn has_other_epoch(&self, excluded: Option<u64>) -> bool {
        self.epochs.len()
            > usize::from(excluded.is_some_and(|epoch| self.epochs.contains_key(&epoch)))
    }

    pub(super) fn release_through(&mut self, completed: u64) {
        // Only the canonical completion owner removes epochs, including empty
        // reservations. Recording/submission alone never retires ownership.
        while self
            .epochs
            .first_key_value()
            .is_some_and(|(&epoch, _)| epoch <= completed)
        {
            let (epoch, ranges) = self.epochs.pop_first().unwrap();
            for (start, _) in ranges {
                self.tree.remove(start, epoch);
            }
        }
    }

    pub(super) fn release_epoch(&mut self, epoch: u64) {
        if let Some(ranges) = self.epochs.remove(&epoch) {
            for (start, _) in ranges {
                self.tree.remove(start, epoch);
            }
        }
    }

    /// A checked CPU consumer publishes only its reserved bytes, not an epoch.
    pub(super) fn release_ranges_through(&mut self, completed: u64, cuts: &[(u64, u64)]) {
        for (&epoch, ranges) in self.epochs.range_mut(..=completed) {
            for &(lo, hi) in cuts {
                let first = ranges.partition_point(|&(_, end)| end <= lo);
                let last = ranges.partition_point(|&(start, _)| start < hi);
                if first >= last {
                    continue;
                }
                let start = ranges[first].0;
                let end = ranges[last - 1].1;
                for &(old, _) in &ranges[first..last] {
                    self.tree.remove(old, epoch);
                }
                let remaining = [(start, lo), (hi, end)]
                    .into_iter()
                    .filter(|&(a, b)| a < b)
                    .collect::<Vec<_>>();
                for &(start, end) in &remaining {
                    self.tree.insert(start, end, epoch);
                }
                ranges.splice(first..last, remaining);
            }
        }
    }
}

fn observe_insert(contained: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static INSERTS: AtomicU64 = AtomicU64::new(0);
    static CONTAINED: AtomicU64 = AtomicU64::new(0);
    if contained {
        CONTAINED.fetch_add(1, Relaxed);
    }
    let inserts = INSERTS.fetch_add(1, Relaxed) + 1;
    if inserts >= 4096 && inserts.is_power_of_two() {
        eprintln!(
            "nvn: pending interval insertions={inserts} already_contained={}",
            CONTAINED.load(Relaxed),
        );
    }
}
