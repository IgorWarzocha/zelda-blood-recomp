//! Exact interval geometry for queued input invalidation and CPU authority.
use super::Snapshot;
use std::ops::Range;

// Snapshot cuts and CPU deltas are sorted disjoint unions. Restrict each read
// to its actual interval instead of revisiting every historical prefix.
pub(super) fn overlapping(ranges: &[Range<usize>], start: usize, end: usize) -> &[Range<usize>] {
    if start >= end {
        return &ranges[..0];
    }
    let first = ranges.partition_point(|range| range.end <= start);
    let count = ranges[first..].partition_point(|range| range.start < end);
    &ranges[first..first + count]
}

pub(super) fn contains(ranges: &[Range<usize>], byte: usize) -> bool {
    let first = ranges.partition_point(|range| range.end <= byte);
    ranges.get(first).is_some_and(|range| range.start <= byte)
}

fn insert(ranges: &mut Vec<Range<usize>>, mut range: Range<usize>) {
    let first = ranges.partition_point(|old| old.end < range.start);
    if ranges
        .get(first)
        .is_some_and(|old| old.start <= range.start && old.end >= range.end)
    {
        return;
    }
    let count = ranges[first..].partition_point(|old| old.start <= range.end);
    if count != 0 {
        range.start = range.start.min(ranges[first].start);
        range.end = range.end.max(ranges[first + count - 1].end);
    }
    // Monotonic new writes append directly. Covered writes keep the same
    // allocation, while overlaps replace only their affected interval slice.
    ranges.splice(first..first + count, [range]);
}

impl Snapshot {
    pub(super) fn invalidate(
        &mut self,
        offset: u64,
        size: u64,
        preserve_cpu_changes: bool,
        cause: crate::native::provenance::Invalidation,
    ) {
        let lo = self.offset.max(offset);
        let hi = (self.offset + self.bytes.len() as u64).min(offset.saturating_add(size));
        if lo >= hi {
            return;
        }
        let range = (lo - self.offset) as usize..(hi - self.offset) as usize;
        let changed = if preserve_cpu_changes {
            overlapping(&self.cpu_changed, range.start, range.end)
        } else {
            &[]
        };
        let mut at = range.start;
        let mut affected = false;
        for changed in changed {
            if at < changed.start {
                insert(&mut self.invalid, at..changed.start.min(range.end));
                affected = true;
            }
            at = at.max(changed.end).min(range.end);
        }
        if at < range.end {
            insert(&mut self.invalid, at..range.end);
            affected = true;
        }
        // An already-covered write still updates the original causal record.
        // Geometry reuse cannot erase an invalidation or renew any source.
        if affected {
            self.last_invalidation = Some(cause.clone());
        }
        if affected
            && self.first_full_invalidation.is_none()
            && matches!(self.invalid.as_slice(), [r] if r.start == 0 && r.end == self.bytes.len())
        {
            self.first_full_invalidation = Some(cause);
        }
    }
}
