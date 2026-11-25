//! Completed storage is indexed by its original pipeline and fitting capacity.
//! One weak owner is examined per admission, not every slot in the layout.
use super::{MAX_IDLE_BYTES, Slot};
use crate::{Pipeline, pipeline::Installed};
use std::{
    any::Any,
    collections::BTreeMap,
    ops::Bound::{Excluded, Unbounded},
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Pool {
    owners: BTreeMap<usize, Owner>,
    cursor: Option<usize>,
}

struct Owner {
    pipeline: Weak<Installed>,
    capacities: BTreeMap<u32, Vec<Slot>>,
    bytes: u64,
}

/// Move dead native objects out of the pool before their destructors run.
pub(super) struct Retired {
    pub bytes: u64,
    _owner: Owner,
}

impl Pool {
    pub fn prune_one(&mut self) -> Option<Retired> {
        let next = self
            .cursor
            .and_then(|cursor| self.owners.range((Excluded(cursor), Unbounded)).next())
            .or_else(|| self.owners.first_key_value())
            .map(|(&key, _)| key)?;
        self.cursor = Some(next);
        if self.owners[&next].pipeline.strong_count() != 0 {
            return None;
        }
        let owner = self.owners.remove(&next).unwrap();
        Some(Retired {
            bytes: owner.bytes,
            _owner: owner,
        })
    }

    pub fn take(
        &mut self,
        pipeline: &Pipeline,
        count: u32,
        prefer: impl Fn(&dyn Any) -> bool,
        idle_bytes: u64,
    ) -> Option<Slot> {
        let key = Arc::as_ptr(&pipeline.0) as usize;
        let owner = self.owners.get_mut(&key)?;
        // The stored Weak keeps this allocation identity from being recycled.
        if owner.pipeline.as_ptr() != Arc::as_ptr(&pipeline.0) {
            return None;
        }
        let (rank, capacity, index) = owner.select(count, prefer)?;
        let rows = owner.capacities.get_mut(&capacity).unwrap();
        let bytes = rows[index].bytes();
        // Preserve an interleaved native variant while the same global budget
        // has room for another similarly charged slot. Pressure repurposes it.
        if rank == 2
            && idle_bytes
                .checked_add(bytes)
                .is_some_and(|total| total <= MAX_IDLE_BYTES)
        {
            return None;
        }
        let slot = rows.swap_remove(index);
        owner.bytes -= bytes;
        if rows.is_empty() {
            owner.capacities.remove(&capacity);
        }
        if owner.capacities.is_empty() {
            self.owners.remove(&key);
        }
        Some(slot)
    }

    pub fn insert(&mut self, slot: Slot) {
        let key = slot.pipeline.as_ptr() as usize;
        let owner = self.owners.entry(key).or_insert_with(|| Owner {
            pipeline: slot.pipeline.clone(),
            capacities: BTreeMap::new(),
            bytes: 0,
        });
        debug_assert!(owner.pipeline.ptr_eq(&slot.pipeline));
        owner.bytes += slot.bytes();
        owner
            .capacities
            .entry(slot.capacity)
            .or_default()
            .push(slot);
    }

    pub fn bytes(&self) -> u64 {
        self.owners.values().map(|owner| owner.bytes).sum()
    }
}

impl Owner {
    fn select(&self, count: u32, prefer: impl Fn(&dyn Any) -> bool) -> Option<(u8, u32, usize)> {
        let mut empty = None;
        let mut mismatch = None;
        for (&capacity, rows) in self.capacities.range(count..) {
            for (index, slot) in rows.iter().enumerate() {
                match slot.native.as_deref() {
                    Some(native) if prefer(native) => return Some((0, capacity, index)),
                    None if empty.is_none() => empty = Some((1, capacity, index)),
                    Some(_) if mismatch.is_none() => mismatch = Some((2, capacity, index)),
                    _ => {}
                }
            }
        }
        empty.or(mismatch)
    }
}
