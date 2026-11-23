//! Exact immutable capture slots in a shared mapped page.
use std::{collections::BTreeMap, ops::Range};

pub(super) const ALIGNMENT: u64 = 256;

pub(super) struct Free(BTreeMap<u64, u64>);

impl Free {
    pub(super) fn new(bytes: u64) -> Self {
        Self([(0, bytes)].into())
    }

    pub(super) fn take(&mut self, bytes: u64) -> Option<Range<u64>> {
        let (&at, &size) = self
            .0
            .iter()
            .filter(|&(_, &size)| size >= bytes)
            .min_by_key(|&(_, &size)| size)?;
        self.0.remove(&at);
        if size > bytes {
            self.0.insert(at + bytes, size - bytes);
        }
        Some(at..at + bytes)
    }

    pub(super) fn give(&mut self, mut range: Range<u64>) {
        if let Some((&before, &size)) = self.0.range(..range.start).next_back() {
            debug_assert!(before + size <= range.start);
            if before + size == range.start {
                self.0.remove(&before);
                range.start = before;
            }
        }
        if let Some((&after, &size)) = self.0.range(range.start..).next() {
            debug_assert!(range.end <= after);
            if range.end == after {
                self.0.remove(&after);
                range.end += size;
            }
        }
        assert!(
            self.0
                .insert(range.start, range.end - range.start)
                .is_none()
        );
    }
}
