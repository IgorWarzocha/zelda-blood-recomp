//! An immutable typed plan owns its exact resource membership, not live contents.
use super::*;
use crate::native::fast_map::FastMap;
use std::collections::HashSet;

pub(super) enum Schedule {
    Single {
        serial: [u64; 1],
        row: [usize; 1],
    },
    Many {
        protected: Vec<u64>,
        images: Vec<u64>,
        sample_rows: FastMap<u64, Vec<usize>>,
    },
}

impl Default for Schedule {
    fn default() -> Self {
        Self::Many {
            protected: Vec::new(),
            images: Vec::new(),
            sample_rows: FastMap::default(),
        }
    }
}

impl Schedule {
    pub(super) fn protected(&self) -> &[u64] {
        match self {
            Self::Single { serial, .. } => serial,
            Self::Many { protected, .. } => protected,
        }
    }

    pub(super) fn images(&self) -> &[u64] {
        match self {
            Self::Single { serial, .. } => serial,
            Self::Many { images, .. } => images,
        }
    }

    pub(super) fn single(serial: u64, row: usize) -> Self {
        Self::Single {
            serial: [serial],
            row: [row],
        }
    }

    pub(super) fn sample_rows(&self, serial: u64) -> &[usize] {
        match self {
            Self::Single { serial: own, row } if own[0] == serial => row,
            Self::Single { .. } => &[],
            Self::Many { sample_rows, .. } => sample_rows.get(&serial).map_or(&[], Vec::as_slice),
        }
    }

    pub(super) fn new(plan: &Plan) -> Self {
        let mut protected = Vec::new();
        let mut images = Vec::new();
        let mut seen_protected = HashSet::new();
        let mut seen_images = HashSet::new();
        let mut live = HashSet::new();
        let mut sample_rows = FastMap::<u64, Vec<usize>>::default();
        let mut base = 0;
        for (spec, entries) in plan.specializations.iter().zip(&plan.entries) {
            for (index, entry) in entries.iter().enumerate() {
                let Some(attached) = entry.attached else {
                    continue;
                };
                let serial = attached.serial.value();
                if seen_protected.insert(serial) {
                    protected.push(serial);
                }
                if spec.shape != n::ImageShape::Buffer && seen_images.insert(serial) {
                    images.push(serial);
                }
                if spec.kind == n::ImageKind::Sampled
                    && spec.shape != n::ImageShape::Buffer
                    && entry.access & n::ACCESS_WRITE == 0
                {
                    sample_rows.entry(serial).or_default().push(base + index);
                } else {
                    live.insert(serial);
                }
            }
            base += entries.len();
        }
        // A live binding of the same serial can replace or change the image
        // owner in this very stage. Keep the original source route for it.
        sample_rows.retain(|serial, _| !live.contains(serial));
        Self::Many {
            protected,
            images,
            sample_rows,
        }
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
