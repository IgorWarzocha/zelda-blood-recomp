//! Readiness belongs to one ordered replica ledger and the original effect owner.
//! The weak reverse links are revoked when any represented image is invalidated.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Certificate {
    source: Weak<dyn Send + Sync>,
    ready: Arc<AtomicBool>,
    rows: usize,
}

#[derive(Default)]
pub(super) struct Groups {
    entries: HashMap<usize, Certificate>,
    rows: usize,
    requests: usize,
}

impl Groups {
    pub fn ready(&self, group: rows::Group<'_>) -> bool {
        group.read_only()
            && self
                .entries
                .get(&group.identity())
                .is_some_and(|c| c.ready.load(Ordering::Relaxed))
    }

    fn prune(&mut self) {
        self.entries
            .retain(|_, c| c.source.strong_count() != 0 && c.ready.load(Ordering::Relaxed));
        self.rows = self.entries.values().map(|c| c.rows).sum();
    }

    fn allocate(&mut self, group: rows::Group<'_>) -> Option<Arc<AtomicBool>> {
        if !group.read_only() || group.len() == 0 {
            return None;
        }
        if let Some(old) = self.entries.remove(&group.identity()) {
            self.rows -= old.rows;
        }
        self.requests += 1;
        if self.requests.is_multiple_of(256) {
            self.prune();
        }
        // Optional metadata never refuses an operation or retains its resources.
        // Limit both the certificates and their image reverse-link memberships.
        if self.entries.len() >= 16_384 || group.len() > 65_536 - self.rows {
            return None;
        }
        Some(Arc::new(AtomicBool::new(true)))
    }

    fn insert(&mut self, group: rows::Group<'_>, ready: Arc<AtomicBool>) {
        self.rows += group.len();
        self.entries.insert(
            group.identity(),
            Certificate {
                source: group.lifetime(),
                ready,
                rows: group.len(),
            },
        );
    }
}

impl Replicas {
    pub(in crate::graphics::guest_memory::residency::aliases) fn group_ready(
        &self,
        group: rows::Group<'_>,
    ) -> bool {
        self.groups.ready(group)
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn admit_group(
        &mut self,
        group: rows::Group<'_>,
    ) -> bool {
        let Some(ready) = self.groups.allocate(group) else {
            return false;
        };
        for access in group.all().filter(|a| a.read) {
            let image = &access.image;
            let Some(current) = self
                .ready
                .get_mut(&(Arc::as_ptr(&image.geometry) as usize))
                .filter(|r| r.surface == image.surface.identity())
            else {
                return false;
            };
            // Amortise stale-link cleanup. Scanning every live subscriber on
            // every admission would recreate a quadratic material walk here.
            if current.readers.len() >= 32 && current.readers.len().is_power_of_two() {
                current.readers.retain(|r| r.strong_count() != 0);
            }
            current.readers.push(Arc::downgrade(&ready));
        }
        self.groups.insert(group, ready);
        true
    }
}
