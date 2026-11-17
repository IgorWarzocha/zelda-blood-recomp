//! Retained original root facts, independent of mutable replay verdicts.
use super::*;

pub(in crate::native) struct NativeRootSnapshot {
    pub roots: NativeRootSelection,
    pub failures: StorageFailures,
}

#[derive(Default)]
pub(super) struct Membership {
    ranges: Box<[Range<usize>]>,
    operands: operands::Operands,
    len: usize,
}

impl Membership {
    pub(super) fn new(entries: &[NativeRoot], ranges: Vec<Range<usize>>) -> Self {
        let len = ranges.iter().map(Range::len).sum();
        let operands = operands::Operands::new(
            ranges
                .iter()
                .flat_map(|range| entries[range.clone()].iter()),
        );
        Self {
            ranges: ranges.into_boxed_slice(),
            operands,
            len,
        }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + 2 * std::mem::size_of::<usize>()
            + self.ranges.len() * std::mem::size_of::<Range<usize>>()
            + self.operands.retained_bytes()
    }
}

#[derive(Clone)]
pub(in crate::native) struct NativeRootSelection {
    entries: Arc<Vec<NativeRoot>>,
    membership: Arc<Membership>,
}

impl NativeRootSelection {
    pub(super) fn new(entries: Arc<Vec<NativeRoot>>, membership: Arc<Membership>) -> Self {
        Self {
            entries,
            membership,
        }
    }

    pub(in crate::native) fn iter(&self) -> impl Iterator<Item = &NativeRoot> {
        self.membership
            .ranges
            .iter()
            .flat_map(|range| self.entries[range.clone()].iter())
    }

    pub(in crate::native) fn materialise(&self) -> Vec<NativeRoot> {
        let mut roots = Vec::with_capacity(self.len());
        roots.extend(self.iter().cloned());
        roots
    }

    pub(in crate::native) fn len(&self) -> usize {
        self.membership.len
    }

    pub(in crate::native) fn direct_operands(
        &self,
        unresolved: u32,
    ) -> Result<&[(u8, u32)], NativeRootFallback> {
        self.membership.operands.get(unresolved)
    }
}
