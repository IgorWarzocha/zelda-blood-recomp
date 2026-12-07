//! Pool retirement nominates only its image incarnations and current virtual
//! aliases. Membership owns scalar identities, not surfaces or guest authority.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Index {
    pools: BTreeMap<u64, BTreeSet<u64>>,
    virtuals: BTreeMap<u32, BTreeSet<(u64, u64, u64)>>,
}

impl Index {
    fn virtual_key(id: u64, owner: &Owner) -> (u32, (u64, u64, u64)) {
        let bytes = owner.layout.size.max(1);
        let bits = u64::BITS - (bytes - 1).leading_zeros();
        (
            bits,
            (
                owner.storage,
                owner.storage.saturating_add(owner.layout.size),
                id,
            ),
        )
    }

    fn insert(&mut self, id: u64, owner: &Owner) {
        self.pools.entry(owner.pool.serial).or_default().insert(id);
        if owner.pool.is_virtual() {
            let (bits, key) = Self::virtual_key(id, owner);
            self.virtuals.entry(bits).or_default().insert(key);
        }
    }

    fn remove(&mut self, id: u64, owner: &Owner) {
        if let Some(ids) = self.pools.get_mut(&owner.pool.serial) {
            ids.remove(&id);
            if ids.is_empty() {
                self.pools.remove(&owner.pool.serial);
            }
        }
        if owner.pool.is_virtual() {
            let (bits, key) = Self::virtual_key(id, owner);
            let rows = self.virtuals.get_mut(&bits).unwrap();
            rows.remove(&key);
            if rows.is_empty() {
                self.virtuals.remove(&bits);
            }
        }
    }

    // Each size bucket bounds the earliest possible overlapping start. The
    // exact end check preserves holes before original backing qualification.
    pub(super) fn virtual_overlaps(&self, range: Range<u64>, out: &mut BTreeSet<u64>) {
        for (&bits, rows) in &self.virtuals {
            let width = 1u64.checked_shl(bits).unwrap_or(u64::MAX);
            let first = range.start.saturating_sub(width.saturating_sub(1));
            out.extend(
                rows.range((first, 0, 0)..(range.end, 0, 0))
                    .filter_map(|&(_, end, id)| (end > range.start).then_some(id)),
            );
        }
    }
}

impl Entries {
    pub(super) fn insert_owner(&mut self, id: u64, owner: Owner) {
        if let Some(mut old) = self.owners.remove(&id) {
            old.mapping.retire();
            self.owner_index.remove(id, &old);
            Self::remove_direct_from_pools(
                &mut self.direct_by_pool,
                &mut self.direct_virtual_dirty,
                id,
                &mut old.direct_backing_pools,
            );
        }
        self.owner_index.insert(id, &owner);
        self.owners.insert(id, owner);
    }

    pub(super) fn prune_owners(&mut self) {
        let index = &mut self.owner_index;
        let direct_by_pool = &mut self.direct_by_pool;
        let direct_virtual_dirty = &mut self.direct_virtual_dirty;
        self.owners.retain(|&id, owner| {
            let live = owner.life.strong_count() != 0;
            if !live {
                owner.mapping.retire();
                index.remove(id, owner);
                if owner.direct_registrations > 0 {
                    Self::remove_direct_from_pools(
                        direct_by_pool,
                        direct_virtual_dirty,
                        id,
                        &mut owner.direct_backing_pools,
                    );
                }
            }
            live
        });
        let owners = &self.owners;
        self.linear_surfaces.retain(|id| owners.contains_key(id));
    }

    pub(in crate::graphics::guest_memory) fn retirement_candidates(
        &self,
        serial: u64,
        mapped: impl Iterator<Item = Range<u64>>,
    ) -> BTreeSet<u64> {
        let mut ids = self
            .owner_index
            .pools
            .get(&serial)
            .cloned()
            .unwrap_or_default();
        for range in mapped {
            self.owner_index.virtual_overlaps(range, &mut ids);
        }
        ids
    }
}
