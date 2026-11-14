//! Logical view counts preserve parent destruction guards without global scans.
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct ViewOwners(HashMap<u64, usize>);

impl ViewOwners {
    pub(super) fn insert(&mut self, owner: u64) {
        *self.0.entry(owner).or_default() += 1;
    }

    pub(super) fn remove(&mut self, owner: u64) {
        let count = self.0.get_mut(&owner).expect("removed view has an owner");
        *count -= 1;
        if *count == 0 {
            self.0.remove(&owner);
        }
    }

    pub(super) fn contains(&self, owner: u64) -> bool {
        self.0.contains_key(&owner)
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}
