//! Live descriptor membership changes with registration, not each retiring pool.
//! Admitted books keep their original slots and resource owners independently.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Index {
    dependents: BTreeMap<u64, BTreeSet<Slot>>,
    slots: usize,
}

impl Index {
    fn dependencies(slot: Slot, value: &Registered) -> impl Iterator<Item = u64> {
        let texture = match value {
            Registered::Texture(texture) => Some(texture.backing_serial()),
            Registered::Sampler(_) => None,
        };
        std::iter::once(slot.0).chain(texture.filter(|&serial| serial != slot.0))
    }

    pub(super) fn insert(&mut self, slot: Slot, value: &Registered) {
        for serial in Self::dependencies(slot, value) {
            self.dependents.entry(serial).or_default().insert(slot);
        }
        self.slots += 1;
    }

    pub(super) fn remove(&mut self, slot: Slot, value: &Registered) {
        for serial in Self::dependencies(slot, value) {
            if let Some(slots) = self.dependents.get_mut(&serial) {
                slots.remove(&slot);
                if slots.is_empty() {
                    self.dependents.remove(&serial);
                }
            }
        }
        self.slots -= 1;
    }
}

impl Descriptors {
    pub fn retire(&mut self, serial: u64) -> Result<(), BootFault> {
        self.physical.remove(&serial);
        let next = add(self.virtual_slots.number(), 1)?;
        let registered = self.retiring.slots;
        let removed = self.retiring.dependents.remove(&serial).unwrap_or_default();
        let mut external = 0;
        for &slot in &removed {
            let entry = self
                .book
                .slots
                .get(&slot)
                .expect("live descriptor membership");
            entry.generation.revoke_shared();
            if slot.0 != serial {
                self.physical.get_mut(&slot.0).unwrap().advance(next);
                external += 1;
            }
            self.retiring.remove(slot, &entry.value);
        }
        if !removed.is_empty() {
            self.virtual_slots.advance(next);
        }
        let book = Arc::make_mut(&mut self.book);
        book.physical.remove(&serial);
        book.virtual_slots = self.virtual_slots.stamp();
        let candidates = removed.len();
        for slot in removed {
            book.slots.remove(slot);
            if let Some(generation) = self.physical.get(&slot.0) {
                book.physical.insert(slot.0, generation.stamp());
            }
        }
        eprintln!(
            "nvn.pool_retire_index kind=descriptors pool={serial} candidates={candidates} registered={registered} external={external}"
        );
        Ok(())
    }
}
