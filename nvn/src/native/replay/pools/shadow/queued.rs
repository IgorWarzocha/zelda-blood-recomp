//! Captured CPU copies survive every physical prefix of their consuming operation.
use super::Error;
use std::ops::Range;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(in crate::native::replay) struct InputScope(Arc<AtomicBool>);

impl InputScope {
    pub(in crate::native::replay) fn crossed_prefix(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub(super) struct Protection {
    scope: Weak<AtomicBool>,
    ranges: Vec<Range<usize>>,
}

impl Protection {
    pub(super) fn protect(
        &mut self,
        scope: &InputScope,
        ranges: &[Range<usize>],
    ) -> Result<(), Error> {
        // The retained weak owner keeps its allocation identity alive even
        // after expiration. Compare that identity without taking a new weak
        // reference for every range in the same operation.
        if self.scope.as_ptr() != Arc::as_ptr(&scope.0) {
            if self.scope.upgrade().is_some() {
                return Err(Error::Argument.context("queued inputs crossed live operation scopes"));
            }
            self.ranges.clear();
            self.scope = Arc::downgrade(&scope.0);
        }
        for range in ranges {
            self.include(range.clone());
        }
        Ok(())
    }

    fn include(&mut self, mut range: Range<usize>) {
        // This owner is always sorted and disjoint. A repeated consumer often
        // names already protected bytes; it does not change the union. Keep
        // scope validation above live, and visit only new overlaps here.
        let first = self.ranges.partition_point(|old| old.end < range.start);
        if self
            .ranges
            .get(first)
            .is_some_and(|old| old.start <= range.start && range.end <= old.end)
        {
            return;
        }
        let mut end = first;
        while let Some(old) = self.ranges.get(end)
            && old.start <= range.end
        {
            range.start = range.start.min(old.start);
            range.end = range.end.max(old.end);
            end += 1;
        }
        if first == end {
            self.ranges.insert(first, range);
        } else {
            self.ranges[first] = range;
            self.ranges.drain(first + 1..end);
        }
    }

    pub(super) fn ranges(&self) -> &[Range<usize>] {
        if self.scope.strong_count() == 0 {
            &[]
        } else {
            &self.ranges
        }
    }

    pub(super) fn covers(&self, scope: &InputScope, range: &Range<usize>) -> bool {
        if range.is_empty() {
            return true;
        }
        if self.scope.as_ptr() != Arc::as_ptr(&scope.0) {
            return false;
        }
        let at = self.ranges.partition_point(|old| old.end <= range.start);
        self.ranges
            .get(at)
            .is_some_and(|old| old.start <= range.start && old.end >= range.end)
    }

    pub(super) fn block_prologue(&self, blocked: &mut Vec<Range<usize>>) {
        if let Some(scope) = self.scope.upgrade() {
            // The recorded copy, not a GPU-writer claim, owns these exact bytes.
            // A later CPU prologue must not replace them before their consumer.
            scope.store(true, Ordering::Relaxed);
            blocked.extend_from_slice(&self.ranges);
        }
    }
}
