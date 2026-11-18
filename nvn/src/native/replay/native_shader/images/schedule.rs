//! An immutable typed plan owns its exact resource membership, not live contents.
use super::*;
use std::collections::HashSet;

pub(super) enum Schedule {
    Single([u64; 1]),
    Many {
        protected: Vec<u64>,
        images: Vec<u64>,
    },
}

impl Default for Schedule {
    fn default() -> Self {
        Self::Many {
            protected: Vec::new(),
            images: Vec::new(),
        }
    }
}

impl Schedule {
    pub(super) fn protected(&self) -> &[u64] {
        match self {
            Self::Single(ids) => ids,
            Self::Many { protected, .. } => protected,
        }
    }

    pub(super) fn images(&self) -> &[u64] {
        match self {
            Self::Single(ids) => ids,
            Self::Many { images, .. } => images,
        }
    }

    pub(super) fn new(plan: &Plan) -> Self {
        let mut protected = Vec::new();
        let mut images = Vec::new();
        let mut seen_protected = HashSet::new();
        let mut seen_images = HashSet::new();
        for (spec, entries) in plan.specializations.iter().zip(&plan.entries) {
            for serial in entries
                .iter()
                .filter_map(|entry| entry.attached.map(|attached| attached.serial.value()))
            {
                if seen_protected.insert(serial) {
                    protected.push(serial);
                }
                if spec.shape != n::ImageShape::Buffer && seen_images.insert(serial) {
                    images.push(serial);
                }
            }
        }
        Self::Many { protected, images }
    }
}

pub(super) fn empty_resources() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static USES: AtomicU64 = AtomicU64::new(0);
    let count = USES.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: empty native image resource schedules={count}; no image membership or residency traversal, stage constants/global access/faults remain independent"
        );
    }
}
