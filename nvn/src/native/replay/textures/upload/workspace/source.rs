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
}

impl Source {
    pub(super) fn unchanged(&mut self, bytes: &Arc<Vec<u8>>, range: &Range<usize>) -> bool {
        let unchanged = self
            .initialized
            .iter()
            .any(|old| old.start <= range.start && old.end >= range.end)
            && self.capture.upgrade().is_some_and(|old| {
                Arc::ptr_eq(&old, bytes) || old[range.clone()] == bytes[range.clone()]
            });
        self.checks += 1;
        if unchanged {
            self.skipped += 1;
            self.skipped_bytes += range.len() as u64;
        }
        if self.checks.is_power_of_two() {
            eprintln!(
                "nvn: detile source workspace checks={} retained_feeds={} retained_bytes={}; exact immutable bytes already initialized in queue order, image conversion and guest source validation retained",
                self.checks, self.skipped, self.skipped_bytes,
            );
        }
        unchanged
    }

    /// Called only after a successful feed or an exact retained-byte check.
    pub(super) fn remember(&mut self, bytes: &Arc<Vec<u8>>, range: Range<usize>) {
        if !self.capture.ptr_eq(&Arc::downgrade(bytes)) {
            self.initialized.clear();
            self.capture = Arc::downgrade(bytes);
        }
        self.initialized.push(range);
        self.initialized.sort_unstable_by_key(|range| range.start);
        let mut count = 0;
        for index in 0..self.initialized.len() {
            let range = self.initialized[index].clone();
            if count != 0 && self.initialized[count - 1].end >= range.start {
                self.initialized[count - 1].end = self.initialized[count - 1].end.max(range.end);
            } else {
                self.initialized[count] = range;
                count += 1;
            }
        }
        self.initialized.truncate(count);
    }

    pub(super) fn invalidate(&mut self) {
        self.capture = Weak::new();
        self.initialized.clear();
    }
}
