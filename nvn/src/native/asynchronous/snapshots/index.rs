//! Immutable packet intervals. Nested/duplicate captures remain distinct;
//! subtree end maxima avoid scanning unrelated captures behind a long interval.
use super::Snapshot;
use std::collections::HashMap;

struct Interval {
    start: u64,
    end: u64,
    subtree_end: u64,
    snapshot: usize,
}

#[derive(Default)]
pub(super) struct Index(HashMap<u64, Vec<Interval>>);

fn augment(ranges: &mut [Interval]) -> u64 {
    if ranges.is_empty() {
        return 0;
    }
    let mid = ranges.len() / 2;
    let (left, rest) = ranges.split_at_mut(mid);
    let (root, right) = rest.split_first_mut().unwrap();
    root.subtree_end = root.end.max(augment(left)).max(augment(right));
    root.subtree_end
}

fn query(ranges: &[Interval], start: u64, end: u64, found: &mut Vec<usize>) {
    if ranges.is_empty() {
        return;
    }
    let mid = ranges.len() / 2;
    let root = &ranges[mid];
    if root.subtree_end <= start {
        return;
    }
    query(&ranges[..mid], start, end, found);
    if root.start >= end {
        return;
    }
    if root.end > start {
        found.push(root.snapshot);
    }
    query(&ranges[mid + 1..], start, end, found);
}

impl Index {
    pub(super) fn build(snapshots: &[Snapshot]) -> Self {
        let mut index = Self::default();
        for (snapshot, range) in snapshots.iter().enumerate() {
            index.0.entry(range.serial).or_default().push(Interval {
                start: range.offset,
                end: range.offset + range.bytes.len() as u64,
                subtree_end: 0,
                snapshot,
            });
        }
        for ranges in index.0.values_mut() {
            ranges.sort_unstable_by_key(|r| (r.start, r.snapshot));
            augment(ranges);
        }
        index
    }

    pub(super) fn overlapping(&self, serial: u64, start: u64, size: u64) -> Vec<usize> {
        let mut found = Vec::new();
        if size != 0 {
            if let Some(ranges) = self.0.get(&serial) {
                query(ranges, start, start.saturating_add(size), &mut found);
            }
        }
        // Input overlays and provenance retain original capture order, even
        // where separate GPU wrappers captured overlapping physical intervals.
        found.sort_unstable();
        found
    }

    pub(super) fn retained_len(&self) -> usize {
        self.0
            .values()
            .map(|v| v.capacity() * std::mem::size_of::<Interval>())
            .sum()
    }
}
