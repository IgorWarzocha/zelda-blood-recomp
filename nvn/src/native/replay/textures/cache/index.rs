//! Only inactive native owners participate in oldest-first victim lookup.
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(in crate::native::replay) struct Index {
    order: BTreeSet<(u64, u64)>,
    ages: HashMap<u64, u64>,
}

impl Index {
    pub(in crate::native::replay) fn touch(&mut self, serial: u64, age: u64) {
        if let Some(old) = self.ages.insert(serial, age) {
            self.order.remove(&(old, serial));
        }
        self.order.insert((age, serial));
    }

    pub(in crate::native::replay) fn remove(&mut self, serial: u64) {
        if let Some(age) = self.ages.remove(&serial) {
            self.order.remove(&(age, serial));
        }
    }

    pub(in crate::native::replay) fn oldest(&self) -> impl Iterator<Item = u64> + '_ {
        self.order.iter().map(|&(_, serial)| serial)
    }
}
