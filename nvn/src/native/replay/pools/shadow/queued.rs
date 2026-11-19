//! Captured CPU copies survive every physical prefix of their consuming operation.
use super::{Error, coverage::Ranges};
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
    ranges: Ranges,
}

impl Protection {
    pub(super) fn protect(
        &mut self,
        scope: &InputScope,
        ranges: &[Range<usize>],
    ) -> Result<(), Error> {
        self.protect_ranges(scope, ranges.iter().cloned())
    }
    pub(super) fn protect_ranges(
        &mut self,
        scope: &InputScope,
        ranges: impl IntoIterator<Item = Range<usize>>,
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
            self.ranges.insert(range);
        }
        Ok(())
    }

    pub(super) fn ranges(&self) -> &[Range<usize>] {
        if self.scope.strong_count() == 0 {
            &[]
        } else {
            self.ranges.as_slice()
        }
    }

    pub(super) fn covers(&self, scope: &InputScope, range: &Range<usize>) -> bool {
        if range.is_empty() {
            return true;
        }
        if self.scope.as_ptr() != Arc::as_ptr(&scope.0) {
            return false;
        }
        self.ranges.covers(range)
    }

    pub(super) fn append_intersections(
        &self,
        scope: &InputScope,
        range: &Range<usize>,
        output: &mut Vec<Range<usize>>,
    ) {
        if self.scope.as_ptr() == Arc::as_ptr(&scope.0) {
            output.extend(self.ranges.intersections(range));
        }
    }

    pub(super) fn block_prologue(&self, blocked: &mut Vec<Range<usize>>) {
        if let Some(scope) = self.scope.upgrade() {
            // The recorded copy, not a GPU-writer claim, owns these exact bytes.
            // A later CPU prologue must not replace them before their consumer.
            scope.store(true, Ordering::Relaxed);
            blocked.extend_from_slice(self.ranges.as_slice());
        }
    }
}
