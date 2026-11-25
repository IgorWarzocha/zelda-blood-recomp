//! Original effect owners subscribe to image replicas once. Material proofs
//! compose those flags instead of registering every image for every combination.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const METADATA_LIMIT: usize = 16 * 1024 * 1024;

enum Proof {
    Leaf(Arc<AtomicBool>),
    Material(Box<[Arc<AtomicBool>]>),
}

impl Proof {
    fn ready(&self) -> bool {
        match self {
            Self::Leaf(flag) => flag.load(Ordering::Relaxed),
            Self::Material(flags) => flags.iter().all(|flag| flag.load(Ordering::Relaxed)),
        }
    }
}

struct Certificate {
    source: Weak<dyn Send + Sync>,
    proof: Proof,
    charge: usize,
}

#[derive(Default)]
pub(super) struct Groups {
    entries: HashMap<usize, Certificate>,
    bytes: usize,
    admissions: usize,
}

impl Groups {
    pub fn ready(&self, group: rows::Group<'_>) -> bool {
        group.read_only()
            && self
                .entries
                .get(&group.identity())
                .is_some_and(|c| c.proof.ready())
    }

    fn leaf(&self, group: rows::Group<'_>) -> Option<&Arc<AtomicBool>> {
        match &self.entries.get(&group.identity())?.proof {
            Proof::Leaf(flag) if flag.load(Ordering::Relaxed) => Some(flag),
            _ => None,
        }
    }

    fn prune(&mut self) {
        self.entries
            .retain(|_, c| c.source.strong_count() != 0 && c.proof.ready());
        self.bytes = self.entries.values().map(|c| c.charge).sum();
    }

    fn reserve(&mut self, group: rows::Group<'_>, memberships: usize) -> Option<usize> {
        if !group.read_only() || group.len() == 0 {
            return None;
        }
        if let Some(old) = self.entries.remove(&group.identity()) {
            self.bytes -= old.charge;
        }
        self.admissions += 1;
        if self.admissions.is_multiple_of(512) {
            self.prune();
        }
        // Charge the actual certificate and its reverse links/dependency flags.
        // Leaf membership is shared by every material using that effect owner.
        let charge = (std::mem::size_of::<(usize, Certificate)>()
            + 3 * std::mem::size_of::<usize>())
        .saturating_add(memberships.saturating_mul(std::mem::size_of::<Weak<AtomicBool>>()));
        (charge <= METADATA_LIMIT.saturating_sub(self.bytes)).then_some(charge)
    }

    fn insert(&mut self, group: rows::Group<'_>, proof: Proof, charge: usize) {
        self.bytes += charge;
        self.entries.insert(
            group.identity(),
            Certificate {
                source: group.lifetime(),
                proof,
                charge,
            },
        );
    }
}

impl Replicas {
    pub(in crate::graphics::guest_memory::residency::aliases) fn group_ready(
        &self,
        group: rows::Group<'_>,
    ) -> bool {
        if !group.read_only() {
            return false;
        }
        self.groups.ready(group)
            || group.effects().is_some_and(|effects| {
                effects
                    .iter()
                    .all(|effect| self.groups.ready(rows::Group::Effect(effect)))
            })
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn group_cache_bytes(&self) -> usize {
        self.groups.bytes
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn admit_group(
        &mut self,
        group: rows::Group<'_>,
    ) -> bool {
        if let Some(effects) = group.effects() {
            if !group.read_only() {
                return false;
            }
            for effect in effects {
                let leaf = rows::Group::Effect(effect);
                if !self.groups.ready(leaf) && !self.admit_leaf(leaf) {
                    return false;
                }
            }
            // Pressure may decline the optional composite; the original leaf
            // proofs still answer this material without walking its image rows.
            if let Some(charge) = self.groups.reserve(group, effects.len()) {
                let mut flags = Vec::with_capacity(effects.len());
                for effect in effects {
                    let Some(flag) = self.groups.leaf(rows::Group::Effect(effect)) else {
                        return false;
                    };
                    if !flags.iter().any(|old| Arc::ptr_eq(old, flag)) {
                        flags.push(flag.clone());
                    }
                }
                self.groups
                    .insert(group, Proof::Material(flags.into_boxed_slice()), charge);
            }
            return true;
        }
        self.admit_leaf(group)
    }

    fn admit_leaf(&mut self, group: rows::Group<'_>) -> bool {
        let Some(charge) = self.groups.reserve(group, group.len()) else {
            return false;
        };
        let ready = Arc::new(AtomicBool::new(true));
        for access in group.all().filter(|a| a.read) {
            let image = &access.image;
            let Some(current) = self
                .ready
                .get_mut(&(Arc::as_ptr(&image.geometry) as usize))
                .filter(|r| r.surface == image.surface.identity())
            else {
                return false;
            };
            if current.readers.len() >= 32 && current.readers.len().is_power_of_two() {
                // A material may still own an already-false leaf flag. Such
                // a flag needs no further invalidation subscription here.
                current
                    .readers
                    .retain(|r| r.upgrade().is_some_and(|flag| flag.load(Ordering::Relaxed)));
            }
            current.readers.push(Arc::downgrade(&ready));
        }
        self.groups.insert(group, Proof::Leaf(ready), charge);
        true
    }
}
