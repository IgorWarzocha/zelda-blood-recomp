//! Ordered source precedence with work proportional to intersecting coverage.
use std::{collections::BTreeMap, ops::Range as Interval};

pub(super) struct Coverage(BTreeMap<u64, u64>);

impl Coverage {
    // Input is already the sorted disjoint union of live owners and queued CPU
    // captures. Entries are geometry only, never a replacement source witness.
    pub(super) fn new(ranges: Vec<Interval<u64>>) -> Self {
        Self(
            ranges
                .into_iter()
                .filter(|range| !range.is_empty())
                .map(|range| (range.start, range.end))
                .collect(),
        )
    }

    pub(super) fn claim(&mut self, range: Interval<u64>, mut append: impl FnMut(Interval<u64>)) {
        if range.is_empty() {
            return;
        }
        let mut at = range.start;
        let mut start = range.start;
        let mut end = range.end;
        if let Some((&previous, &limit)) = self.0.range(..=range.start).next_back() {
            if limit >= range.end {
                return;
            }
            if limit >= range.start {
                self.0.remove(&previous);
                start = previous;
                at = limit;
            }
        }
        // Include adjacency at the end so the retained union stays normalized.
        // Extraction visits each absorbed interval once. Later candidates can
        // fill remaining holes but cannot displace an earlier immutable source.
        for (cut, limit) in self.0.extract_if(range.start..=range.end, |_, _| true) {
            if at < cut {
                append(at..cut.min(range.end));
            }
            at = at.max(limit).min(range.end);
            end = end.max(limit);
        }
        if at < range.end {
            append(at..range.end);
        }
        self.0.insert(start, end);
    }

    pub(super) fn into_ranges(self) -> Vec<Interval<u64>> {
        self.0.into_iter().map(|(start, end)| start..end).collect()
    }
}
