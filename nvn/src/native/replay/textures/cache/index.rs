//! Scan-resistant residency: one-touch streams yield before reused images.
use std::collections::{BTreeSet, HashMap};

struct Entry {
    age: u64,
    bytes: u64,
    hot: bool,
    inactive: bool,
}

#[derive(Default)]
pub(in crate::native::replay) struct Index {
    probation: BTreeSet<(u64, u64)>,
    hot: BTreeSet<(u64, u64)>,
    entries: HashMap<u64, Entry>,
    hot_bytes: u64,
    hot_limit: u64,
}

impl Index {
    pub(in crate::native::replay) fn budget(&mut self, bytes: u64) {
        // Bound the reused set by bytes, not wrapper count: decoded ASTC images
        // differ wildly in size. Probation still has room to establish reuse.
        self.hot_limit = bytes - bytes / 4;
        self.rebalance();
    }

    pub(in crate::native::replay) fn touch(
        &mut self,
        serial: u64,
        age: u64,
        bytes: u64,
        inactive: bool,
    ) {
        // Restoring command protection is not a second texture use. Only the
        // actual view-resolution clock can promote an existing owner.
        let hot = self
            .entries
            .get(&serial)
            .is_some_and(|entry| entry.hot || entry.age != age);
        self.remove(serial);
        self.entries.insert(
            serial,
            Entry {
                age,
                bytes,
                hot,
                inactive,
            },
        );
        if hot {
            self.hot_bytes += bytes;
        }
        self.insert_order(serial);
        self.rebalance();
    }

    pub(in crate::native::replay) fn protect(&mut self, serial: u64) {
        if let Some(entry) = self.entries.get_mut(&serial) {
            self.probation.remove(&(entry.age, serial));
            self.hot.remove(&(entry.age, serial));
            entry.inactive = false;
        }
    }

    pub(in crate::native::replay) fn restore(&mut self, serial: u64, age: u64, bytes: u64) {
        if let Some(entry) = self.entries.get_mut(&serial) {
            entry.inactive = true;
            self.insert_order(serial);
            self.rebalance();
        } else {
            // An allocation can precede a suspended view preparation.
            self.touch(serial, age, bytes, true);
        }
    }

    pub(in crate::native::replay) fn remove(&mut self, serial: u64) {
        if let Some(entry) = self.entries.remove(&serial) {
            self.probation.remove(&(entry.age, serial));
            self.hot.remove(&(entry.age, serial));
            if entry.hot {
                self.hot_bytes -= entry.bytes;
            }
        }
    }

    pub(in crate::native::replay) fn oldest(&self) -> impl Iterator<Item = u64> + '_ {
        self.probation
            .iter()
            .chain(&self.hot)
            .map(|&(_, serial)| serial)
    }

    fn insert_order(&mut self, serial: u64) {
        let entry = &self.entries[&serial];
        if entry.inactive {
            let order = if entry.hot {
                &mut self.hot
            } else {
                &mut self.probation
            };
            order.insert((entry.age, serial));
        }
    }

    fn rebalance(&mut self) {
        while self.hot_bytes > self.hot_limit {
            let Some((age, serial)) = self.hot.pop_first() else {
                // Prepared identities remain protected even if a whole command
                // exceeds the budget. Restore will rebalance after that command.
                break;
            };
            let entry = self.entries.get_mut(&serial).unwrap();
            self.hot_bytes -= entry.bytes;
            entry.hot = false;
            self.probation.insert((age, serial));
        }
    }
}
