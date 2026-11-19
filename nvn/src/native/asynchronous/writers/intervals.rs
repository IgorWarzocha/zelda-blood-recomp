//! Long-lived resident texture envelopes keep their address-ordered index.
pub(super) mod pending;
pub(super) use crate::native::interval_tree as tree;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Intervals {
    epochs: BTreeMap<u64, Vec<(u64, u64)>>,
    tree: tree::Tree,
}

impl Intervals {
    pub(super) fn begin(&mut self, epoch: u64) {
        self.epochs.entry(epoch).or_default();
    }

    pub(super) fn has_other_epoch(&self, excluded: Option<u64>) -> bool {
        self.epochs.len()
            > usize::from(excluded.is_some_and(|epoch| self.epochs.contains_key(&epoch)))
    }

    pub(super) fn extend_ranges(&self, output: &mut Vec<(u64, u64)>) {
        output.extend(self.epochs.values().flatten().copied());
    }

    pub(super) fn insert(&mut self, epoch: u64, start: u64, end: u64) {
        if start == end {
            return;
        }
        let ranges = self.epochs.entry(epoch).or_default();
        let first = ranges.partition_point(|&(_, hi)| hi < start);
        if ranges
            .get(first)
            .is_some_and(|&(lo, hi)| lo <= start && end <= hi)
        {
            return;
        }
        let mut last = first;
        let mut lo = start;
        let mut hi = end;
        while let Some(&(a, b)) = ranges.get(last).filter(|&&(a, _)| a <= hi) {
            lo = lo.min(a);
            hi = hi.max(b);
            last += 1;
        }
        // A same-start extension updates the node without replacing it.
        if last != first + 1 || ranges[first].0 != lo {
            for &(old, _) in &ranges[first..last] {
                self.tree.remove(old, epoch);
            }
        }
        self.tree.insert(lo, hi, epoch);
        ranges.splice(first..last, [(lo, hi)]);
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

    pub(super) fn release_epoch(&mut self, epoch: u64) {
        if let Some(ranges) = self.epochs.remove(&epoch) {
            for (start, _) in ranges {
                self.tree.remove(start, epoch);
            }
        }
    }
}
