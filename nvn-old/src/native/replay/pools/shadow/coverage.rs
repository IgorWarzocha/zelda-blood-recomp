//! Sorted exact-byte unions. Recording touches never widen to page geometry.
use super::{Range, publication::uncovered};

#[derive(Default)]
pub(super) struct Ranges(Vec<Range<usize>>);

impl Ranges {
    pub(super) fn as_slice(&self) -> &[Range<usize>] {
        &self.0
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn take(&mut self) -> Vec<Range<usize>> {
        std::mem::take(&mut self.0)
    }

    pub(super) fn overlaps(&self, range: &Range<usize>) -> bool {
        !range.is_empty()
            && self
                .0
                .get(self.0.partition_point(|r| r.end <= range.start))
                .is_some_and(|r| r.start < range.end)
    }
    pub(super) fn crossing(&self, range: &Range<usize>) -> &[Range<usize>] {
        if range.is_empty() {
            return &[];
        }
        let first = self.0.partition_point(|r| r.end <= range.start);
        let past = first + self.0[first..].partition_point(|r| r.start < range.end);
        &self.0[first..past]
    }
    pub(super) fn covers(&self, range: &Range<usize>) -> bool {
        let at = self.0.partition_point(|old| old.end <= range.start);
        range.is_empty()
            || self
                .0
                .get(at)
                .is_some_and(|old| old.start <= range.start && old.end >= range.end)
    }

    pub(super) fn insert(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        if let Some(last) = self.0.last_mut()
            && last.start <= range.start
        {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
            } else {
                self.0.push(range);
            }
            return;
        }
        let first = self.0.partition_point(|old| old.end < range.start);
        let Some(old) = self.0.get(first).filter(|old| old.start <= range.end) else {
            self.0.insert(first, range);
            return;
        };
        if old.start <= range.start && range.end <= old.end {
            return;
        }
        // Existing neighbours are strictly separated. Expanding to the
        // touched runs' endpoints cannot bring another neighbour into reach.
        let past = first + 1 + self.0[first + 1..].partition_point(|old| old.start <= range.end);
        let merged = range.start.min(old.start)..range.end.max(self.0[past - 1].end);
        self.0[first] = merged;
        if past > first + 1 {
            self.0.drain(first + 1..past);
        }
    }

    /// The caller has normalized one copy's exact destinations. Merge just
    /// their window, rather than shifting the same retained suffix per run.
    pub(super) fn extend_sorted(&mut self, batch: &[Range<usize>]) {
        if batch.len() <= 4 {
            for range in batch {
                self.insert(range.clone());
            }
            return;
        }
        let start = batch[0].start;
        let end = batch.last().unwrap().end;
        if self.0.last().is_none_or(|old| old.end < start) {
            self.0.extend_from_slice(batch);
            return;
        }
        let first = self.0.partition_point(|old| old.end < start);
        let past = self.0.partition_point(|old| old.start <= end);
        if first == past {
            self.0.splice(first..past, batch.iter().cloned());
            return;
        }
        let existing = &self.0[first..past];
        if existing[0].start <= start && end <= existing[0].end {
            return;
        }
        let mut merged = Self(Vec::with_capacity(existing.len() + batch.len()));
        let mut old = existing.iter().peekable();
        for range in batch {
            while old.peek().is_some_and(|r| r.start <= range.start) {
                merged.insert(old.next().unwrap().clone());
            }
            merged.insert(range.clone());
        }
        for range in old {
            merged.insert(range.clone());
        }
        self.0.splice(first..past, merged.0);
    }

    pub(super) fn remove(&mut self, range: &Range<usize>) {
        if range.is_empty() {
            return;
        }
        let first = self.0.partition_point(|old| old.end <= range.start);
        let end = self.0.partition_point(|old| old.start < range.end);
        if first >= end {
            return;
        }
        let mut keep = Vec::with_capacity(2);
        if self.0[first].start < range.start {
            keep.push(self.0[first].start..range.start);
        }
        if range.end < self.0[end - 1].end {
            keep.push(range.end..self.0[end - 1].end);
        }
        self.0.splice(first..end, keep);
    }

    pub(super) fn gaps(&self, range: Range<usize>) -> Vec<Range<usize>> {
        uncovered(range, &self.0).collect()
    }

    pub(super) fn intersections(&self, range: &Range<usize>) -> Vec<Range<usize>> {
        self.crossing(range)
            .iter()
            .map(|old| old.start.max(range.start)..old.end.min(range.end))
            .collect()
    }
}
