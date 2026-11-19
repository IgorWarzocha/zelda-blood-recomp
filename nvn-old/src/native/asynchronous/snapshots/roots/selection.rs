//! Retained original root facts, independent of mutable replay verdicts.
use super::*;
use crate::native::DeviceSession;

pub(in crate::native) struct NativeRootSnapshot {
    pub roots: NativeRootSelection,
    pub failures: StorageFailures,
}

#[derive(Default)]
pub(super) struct Membership {
    ranges: Box<[Range<usize>]>,
    operands: operands::Operands,
    prepared: Option<Box<PreparedGlobals>>,
    mixed: Option<Box<PreparedMixedGlobals>>,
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
            prepared: None,
            mixed: None,
            len,
        }
    }

    pub(super) fn prepare(
        &mut self,
        runtime: &DeviceSession,
        entries: &[NativeRoot],
        source: [u8; 32],
        analysis: &shader::native::Analysis,
        bounds: Box<[crate::native::replay::Range]>,
        failures: &StorageFailures,
    ) {
        let keys = match self.operands.get(analysis.unresolved_global_access) {
            Ok(keys) => keys,
            Err(NativeRootFallback::ScalarBounds) => {
                if let Some(keys) = self.operands.scalar_operands() {
                    self.mixed = PreparedMixedGlobals::capture(
                        runtime,
                        source,
                        analysis,
                        self.ranges
                            .iter()
                            .flat_map(|range| entries[range.clone()].iter()),
                        keys,
                        failures,
                    )
                    .map(Box::new);
                }
                return;
            }
            Err(_) => return,
        };
        self.prepared = PreparedGlobals::capture(
            runtime,
            source,
            analysis,
            self.ranges
                .iter()
                .flat_map(|range| entries[range.clone()].iter()),
            keys,
            bounds,
            failures,
        )
        .map(Box::new);
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + 2 * std::mem::size_of::<usize>()
            + self.ranges.len() * std::mem::size_of::<Range<usize>>()
            + self.operands.retained_bytes()
            + self
                .prepared
                .as_deref()
                .map_or(0, PreparedGlobals::retained_bytes)
            + self
                .mixed
                .as_deref()
                .map_or(0, PreparedMixedGlobals::retained_bytes)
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

    pub(in crate::native) fn prepared_globals(&self) -> Option<&PreparedGlobals> {
        self.membership.prepared.as_deref()
    }

    pub(in crate::native) fn prepared_mixed_globals(&self) -> Option<&PreparedMixedGlobals> {
        self.membership.mixed.as_deref()
    }

    pub(in crate::native) fn scalar_operands(&self) -> Option<&[(u8, u32)]> {
        self.membership.operands.scalar_operands()
    }
}
