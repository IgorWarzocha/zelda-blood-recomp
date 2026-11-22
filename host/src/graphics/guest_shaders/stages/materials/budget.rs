//! Byte bounds affect optional ownership only, never required realization.
use super::*;
use std::mem::size_of;

impl Selections {
    // Descriptor revocation drops the cache-owned Selected independently of
    // in-flight packet clones. Retire only that exact product's charge, leaving
    // its small key/cell shell in the original clock order.
    pub(super) fn release_retired(&mut self) {
        self.retirements.drain_into(&mut self.retired);
        for retired in self.retired.drain(..) {
            let Some(key) = retired.key.upgrade() else {
                continue;
            };
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if entry.charge.owner.as_ptr() != retired.material.as_ptr() {
                continue;
            }
            let metadata = self.retained.byte_parts().into_iter().sum::<usize>();
            let storage = self.retained.storage_bytes();
            let charge = Charge::retired(&key, entry.material.retained_metadata_bytes());
            self.retained.retain(&charge);
            self.retained.release(&entry.charge);
            entry.charge = charge;
            self.retention_totals.released_products += 1;
            self.retention_totals.released_metadata_bytes += metadata
                .saturating_sub(self.retained.byte_parts().into_iter().sum::<usize>())
                as u64;
            self.retention_totals.released_storage_bytes +=
                storage.saturating_sub(self.retained.storage_bytes());
        }
    }

    // Shared catalogue publication and per-material lazy allocations advance
    // this cheap revision. Unchanged recipes need no allocation walk.
    pub fn finish(
        &mut self,
        key: &Arc<Key>,
        material: &Arc<resident::Material>,
        scope: &DescriptorScope,
    ) {
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        if entry.charge.owner.as_ptr() != Arc::as_ptr(material)
            || entry.charge.revision == material.metadata_revision()
        {
            return;
        }
        // Revocation may already have dropped this cell's product. Accounting
        // does not restore it or grant execution under another admitted book.
        if entry.material.inspect_retained(|_| ()).is_none() {
            return;
        }
        let charge = Charge::from_material(
            material,
            key,
            entry.charge.witnesses,
            entry.material.retained_metadata_bytes(),
        );
        entry
            .material
            .inspect_retained(|selected| selected.charged(charge.revision));
        // Preserve shared/page reference counts throughout replacement, so
        // refresh is not misreported as an externally retained eviction.
        self.retained.retain(&charge);
        self.retained.release(&entry.charge);
        entry.charge = charge;
        self.trim(scope);
    }

    pub(super) fn byte_totals(&self) -> [usize; 3] {
        let index =
            2 * self.entries.capacity() * (size_of::<(Arc<Key>, Entry)>() + size_of::<usize>())
                + self.order.capacity() * size_of::<Arc<Key>>()
                + self.retained.index_bytes()
                + self.retirements.retained_bytes()
                + self.retired.capacity() * size_of::<retired::Product>();
        let [private, shared] = self.retained.byte_parts();
        [private, shared, index]
    }

    fn over_budget(&self) -> bool {
        self.byte_totals().into_iter().sum::<usize>() > retention::METADATA_BYTES
            || self.retained.storage_bytes() > retention::STORAGE_BYTES
    }

    pub(super) fn trim(&mut self, scope: &DescriptorScope) {
        self.release_retired();
        while self.over_budget() {
            let Some(key) = self.order.pop_front() else {
                // Empty indexes must not preserve a former peak allocation.
                self.entries.shrink_to_fit();
                self.order.shrink_to_fit();
                self.retained.shrink_empty();
                break;
            };
            let entry = self
                .entries
                .get_mut(&key)
                .expect("retained selection index");
            let keep = std::mem::take(&mut entry.referenced)
                && entry.material.with_scope(scope, |_| ()).is_some();
            // A second chance can admit this exact scope too. Include any
            // resulting subscription capacity before the next budget check.
            self.retained
                .refresh_cached(&mut entry.charge, entry.material.retained_metadata_bytes());
            if keep {
                self.order.push_back(key);
            } else {
                let entry = self.entries.remove(&key).unwrap();
                drop(entry.material);
                self.retained.release(&entry.charge);
                self.history.evicted(key, self.attempts);
                self.retention_totals.evictions += 1;
            }
        }
    }
}
