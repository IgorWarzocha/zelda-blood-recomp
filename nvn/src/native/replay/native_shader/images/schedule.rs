//! An immutable typed plan owns its exact resource membership, not live contents.
use super::*;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Schedule {
    pub(super) protected: Vec<u64>,
    pub(super) images: Vec<u64>,
}

impl Schedule {
    pub(super) fn new(plan: &Plan) -> Self {
        let mut schedule = Self::default();
        let mut protected = HashSet::new();
        let mut images = HashSet::new();
        for (spec, entries) in plan.specializations.iter().zip(&plan.entries) {
            for serial in entries
                .iter()
                .filter_map(|entry| entry.attached.map(|attached| attached.serial.value()))
            {
                if protected.insert(serial) {
                    schedule.protected.push(serial);
                }
                if spec.shape != n::ImageShape::Buffer && images.insert(serial) {
                    schedule.images.push(serial);
                }
            }
        }
        schedule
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
