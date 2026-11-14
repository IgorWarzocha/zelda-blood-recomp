//! Exact page-aligned native writes awaiting synchronous WP re-arming.
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct DirtyRanges(BTreeMap<u64, u64>);

impl DirtyRanges {
    pub(super) fn insert(&mut self, mut start: u64, mut end: u64) {
        if start >= end {
            return;
        }
        if let Some((&lo, &hi)) = self.0.range(..=start).next_back()
            && hi >= start
        {
            start = lo;
            end = end.max(hi);
            self.0.remove(&lo);
        }
        while let Some((&lo, &hi)) = self.0.range(start..).next() {
            if lo > end {
                break;
            }
            end = end.max(hi);
            self.0.remove(&lo);
        }
        self.0.insert(start, end);
    }

    fn overlap_start(&self, start: u64) -> u64 {
        self.0
            .range(..=start)
            .next_back()
            .filter(|(_, end)| **end > start)
            .map_or(start, |(&lo, _)| lo)
    }

    pub(super) fn intersections(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        if start >= end {
            return Vec::new();
        }
        self.0
            .range(self.overlap_start(start)..end)
            .map(|(&lo, &hi)| (lo.max(start), hi.min(end)))
            .collect()
    }

    /// Called only after every selected range was successfully protected.
    pub(super) fn remove(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let overlaps: Vec<_> = self
            .0
            .range(self.overlap_start(start)..end)
            .map(|(&lo, &hi)| (lo, hi))
            .collect();
        for (lo, hi) in overlaps {
            self.0.remove(&lo);
            if lo < start {
                self.0.insert(lo, start);
            }
            if hi > end {
                self.0.insert(end, hi);
            }
        }
    }
}
