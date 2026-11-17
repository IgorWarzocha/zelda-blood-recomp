//! Reuse only immutable type selection inside one already-owned directory build.
use super::*;
use std::collections::HashSet;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Class {
    opcode: u32,
    storage: bool,
    dimension: u8,
    comparison: bool,
    access: u32,
}

impl Class {
    fn new(usage: &n::ImageUse) -> Self {
        Self {
            opcode: usage.opcode,
            storage: match usage.kind {
                n::ImageKind::Sampled => false,
                n::ImageKind::Storage => true,
            },
            dimension: usage.dimension,
            comparison: usage.comparison,
            access: usage.access,
        }
    }
}

pub(super) struct Eligibility {
    repeated: HashSet<Class>,
    selected: Option<(Class, Vec<usize>)>,
}

impl Eligibility {
    pub(super) fn new(uses: &[n::ImageUse], words: &[handles::Word]) -> Self {
        let mut seen = HashSet::new();
        let mut repeated = HashSet::new();
        for (usage, word) in uses.iter().zip(words) {
            if *word == handles::Word::Opaque {
                let class = Class::new(usage);
                if !seen.insert(class) {
                    repeated.insert(class);
                }
            }
        }
        Self {
            repeated,
            selected: None,
        }
    }

    pub(super) fn begin(&mut self, usage: &n::ImageUse) -> Option<Vec<usize>> {
        let class = Class::new(usage);
        if !self.repeated.contains(&class)
            || self.selected.as_ref().is_some_and(|(old, _)| *old == class)
        {
            return None;
        }
        // At most one class's directory positions survive between uses.
        self.selected = None;
        Some(Vec::new())
    }

    pub(super) fn positions(&self, usage: &n::ImageUse, count: usize) -> Positions<'_> {
        match &self.selected {
            Some((class, positions)) if *class == Class::new(usage) => {
                if positions.len() < count {
                    static OBSERVED: std::sync::Once = std::sync::Once::new();
                    OBSERVED.call_once(|| {
                        eprintln!(
                            "nvn: opaque image eligibility index reused directory_positions={count} selected_positions={} skipped_positions={} opcode={:#x} dimension={}; one build's immutable type selection, ordinary mapping/resource admission retained",
                            positions.len(),
                            count - positions.len(),
                            usage.opcode,
                            usage.dimension,
                        );
                    });
                }
                Positions::Selected(positions.iter())
            }
            _ => Positions::All(0..count),
        }
    }

    pub(super) fn remember(&mut self, usage: &n::ImageUse, positions: Vec<usize>) {
        // These are type-eligible positions, including unmapped textures.
        // The directory remains owned by this build. Texture definitions are
        // immutable by serial and retirement waits for its replay loan.
        self.selected = Some((Class::new(usage), positions));
    }
}

pub(super) enum Positions<'a> {
    All(std::ops::Range<usize>),
    Selected(std::slice::Iter<'a, usize>),
}

impl Iterator for Positions<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::All(positions) => positions.next(),
            Self::Selected(positions) => positions.next().copied(),
        }
    }
}
