//! Byte bounds affect optional ownership only, never required realization.
use super::*;
use std::mem::size_of;

pub(super) const MAX_ENTRIES: usize = 65536;

impl Selections {
    pub(super) fn place(&mut self, key: Arc<Key>) -> u64 {
        let position = self.next_position;
        self.next_position = position.checked_add(1).expect("material clock exhausted");
        self.order.insert(position, key);
        position
    }

    // Descriptor revocation drops the cache-owned Selected independently of
    // in-flight packet clones. Remove the dead entry from both indexes.
    pub(super) fn release_retired(&mut self) {
        self.retirements.drain_into(&mut self.retired);
        for retired in self.retired.drain(..) {
            let Some(key) = retired.key.upgrade() else {
                continue;
            };
            let std::collections::hash_map::Entry::Occupied(entry) = self.entries.entry(key) else {
                continue;
            };
            if entry.get().charge.owner.as_ptr() != retired.material.as_ptr() {
                continue;
            }
            let entry = entry.remove();
            self.order.remove(&entry.position);
            let [private, shared] = self.retained.byte_parts();
            let storage = self.retained.storage_bytes();
            self.retained.release(&entry.charge);
            self.retention_totals.released_products += 1;
            let [after_private, after_shared] = self.retained.byte_parts();
            self.retention_totals.released_metadata_bytes +=
                (private + shared - after_private - after_shared) as u64;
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
        self.maintenance_ticks = self.maintenance_ticks.wrapping_add(1);
        if self.maintenance_ticks.is_multiple_of(64) || self.over_budget() {
            self.trim(scope);
        }
    }

    pub(super) fn byte_totals(&self) -> [usize; 3] {
        let index =
            2 * self.entries.capacity() * (size_of::<(Arc<Key>, Entry)>() + size_of::<usize>())
                + nvn::metadata::tree::<u64, Arc<Key>>(self.order.len())
                + self.retained.index_bytes()
                + self.retirements.retained_bytes()
                + self.retired.capacity() * size_of::<retired::Product>();
        let [private, shared] = self.retained.byte_parts();
        [private, shared, index]
    }

    fn over_budget(&self) -> bool {
        self.entries.len() > MAX_ENTRIES
            || self.byte_totals().into_iter().sum::<usize>() > retention::METADATA_BYTES
            || self.retained.storage_bytes() > retention::STORAGE_BYTES
    }

    pub(super) fn trim(&mut self, scope: &DescriptorScope) {
        self.release_retired();
        while self.over_budget() {
            let Some((_, key)) = self.order.pop_first() else {
                // Empty indexes must not preserve a former peak allocation.
                self.entries.shrink_to_fit();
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
                let position = self.next_position;
                self.next_position = position.checked_add(1).expect("material clock exhausted");
                entry.position = position;
                self.order.insert(position, key);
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
