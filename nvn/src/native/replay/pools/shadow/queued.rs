//! Captured CPU copies survive every physical prefix of their consuming operation.
use super::{Error, union};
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
        let next = Arc::downgrade(&scope.0);
        if !self.scope.ptr_eq(&next) {
            if self.scope.upgrade().is_some() {
                return Err(Error::Argument.context("queued inputs crossed live operation scopes"));
            }
            self.ranges.clear();
            self.scope = next;
        }
        self.ranges.extend_from_slice(ranges);
        union(&mut self.ranges);
        Ok(())
    }

    pub(super) fn ranges(&self) -> &[Range<usize>] {
        if self.scope.strong_count() == 0 {
            &[]
        } else {
            &self.ranges
        }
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
