//! Retained original root facts, independent of mutable replay verdicts.
use super::*;

pub(in crate::native) struct NativeRootSnapshot {
    pub roots: NativeRootSelection,
    pub failures: StorageFailures,
}

#[derive(Clone)]
pub(in crate::native) struct NativeRootSelection {
    entries: Arc<Vec<NativeRoot>>,
    ranges: Arc<[Range<usize>]>,
}

impl NativeRootSelection {
    pub(super) fn new(entries: Arc<Vec<NativeRoot>>, ranges: Arc<[Range<usize>]>) -> Self {
        Self { entries, ranges }
    }

    pub(in crate::native) fn iter(&self) -> impl Iterator<Item = &NativeRoot> {
        self.ranges
            .iter()
            .flat_map(|range| self.entries[range.clone()].iter())
    }

    pub(in crate::native) fn materialise(&self) -> Vec<NativeRoot> {
        let mut roots = Vec::with_capacity(self.len());
        roots.extend(self.iter().cloned());
        roots
    }

    pub(in crate::native) fn len(&self) -> usize {
        self.ranges.iter().map(Range::len).sum()
    }
}
