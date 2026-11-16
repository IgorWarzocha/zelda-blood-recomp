//! Exact initialized bytes in the queue-ordered, read-only detile input buffer.
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Source {
    capture: Weak<Vec<u8>>,
    initialized: Vec<Range<usize>>,
    checks: u64,
    skipped: u64,
    skipped_bytes: u64,
    covered_remembers: u64,
    range_updates: u64,
}

impl Source {
    pub(super) fn unchanged(&mut self, bytes: &Arc<Vec<u8>>, range: &Range<usize>) -> bool {
        let first = self.initialized.partition_point(|old| old.end < range.end);
        let unchanged = self
            .initialized
            .get(first)
            .is_some_and(|old| old.start <= range.start)
            && (self.capture.as_ptr() == Arc::as_ptr(bytes)
                || self
                    .capture
                    .upgrade()
                    .is_some_and(|old| old[range.clone()] == bytes[range.clone()]));
        self.checks += 1;
        if unchanged {
            self.skipped += 1;
            self.skipped_bytes += range.len() as u64;
        }
        if self.checks.is_power_of_two() {
            eprintln!(
                "nvn: detile source workspace checks={} retained_feeds={} retained_bytes={} covered_remembers={} range_updates={}; exact immutable bytes already initialized in queue order, image conversion and guest source validation retained",
                self.checks,
                self.skipped,
                self.skipped_bytes,
                self.covered_remembers,
                self.range_updates,
            );
        }
        unchanged
    }

    /// Called only after a successful feed or an exact retained-byte check.
    pub(super) fn remember(&mut self, bytes: &Arc<Vec<u8>>, range: Range<usize>) {
        if self.capture.as_ptr() != Arc::as_ptr(bytes) {
            self.initialized.clear();
            self.capture = Arc::downgrade(bytes);
        }
        // A hit has already initialized this exact interval. Preserve the
        // ordered union instead of appending, sorting and rebuilding it again.
        let first = self
            .initialized
            .partition_point(|old| old.end < range.start);
        if self
            .initialized
            .get(first)
            .is_some_and(|old| old.start <= range.start && old.end >= range.end)
        {
            self.covered_remembers += 1;
            return;
        }
        let mut union = range;
        let mut last = first;
        while let Some(old) = self
            .initialized
            .get(last)
            .filter(|old| old.start <= union.end)
        {
            union.start = union.start.min(old.start);
            union.end = union.end.max(old.end);
            last += 1;
        }
        drop(self.initialized.splice(first..last, [union]));
        self.range_updates += 1;
    }

    pub(super) fn invalidate(&mut self) {
        self.capture = Weak::new();
        self.initialized.clear();
    }
}
