//! Scan-resistant residency: one-touch streams yield before reused images.
use std::collections::{BTreeSet, HashMap, HashSet};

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
    canonical: BTreeSet<(u64, u64)>,
    residency_pins: HashSet<u64>,
    entries: HashMap<u64, Entry>,
    hot_bytes: u64,
    hot_limit: u64,
    ghosts: HashMap<u64, (u64, u64)>,
    ghost_order: BTreeSet<(u64, u64)>,
    ghost_bytes: u64,
    ghost_limit: u64,
    eviction_clock: u64,
}

impl Index {
    pub(in crate::native::replay) fn budget(&mut self, bytes: u64) {
        // Bound the reused set by bytes, not wrapper count: decoded ASTC images
        // differ wildly in size. Probation still has room to establish reuse.
        self.hot_limit = bytes - bytes / 4;
        self.ghost_limit = bytes;
        self.trim_ghosts();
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
        let returned = self.forget_ghost(serial);
        let hot = returned
            || self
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
            self.canonical.remove(&(entry.age, serial));
            entry.inactive = false;
        }
    }

    pub(in crate::native::replay) fn pin(&mut self, serial: u64) {
        self.residency_pins.insert(serial);
        if let Some(entry) = self.entries.get(&serial) {
            self.probation.remove(&(entry.age, serial));
            self.hot.remove(&(entry.age, serial));
        }
    }

    pub(in crate::native::replay) fn unpin(&mut self, serial: u64) {
        if self.residency_pins.remove(&serial) && self.entries.contains_key(&serial) {
            self.insert_order(serial);
            self.rebalance();
        }
    }

    pub(in crate::native::replay) fn restore(&mut self, serial: u64, age: u64, bytes: u64) {
        if let Some(entry) = self.entries.get_mut(&serial) {
            entry.inactive = true;
            self.insert_order(serial);
            self.rebalance();
        } else {
            // An allocation can precede a suspended view preparation.
            // Restoring it is not a use, even when it has eviction history.
            self.entries.insert(
                serial,
                Entry {
                    age,
                    bytes,
                    hot: false,
                    inactive: true,
                },
            );
            self.insert_order(serial);
        }
    }

    pub(in crate::native::replay) fn evicted(&mut self, serial: u64) {
        let Some(entry) = self.entries.get(&serial) else {
            return;
        };
        let bytes = entry.bytes;
        // A cold image can have an old use age when it is evicted NOW. Ghost
        // survival follows eviction order, not the recency of its former use.
        self.eviction_clock = self
            .eviction_clock
            .checked_add(1)
            .expect("texture eviction clock");
        let age = self.eviction_clock;
        self.forget_ghost(serial);
        self.ghosts.insert(serial, (age, bytes));
        self.ghost_order.insert((age, serial));
        self.ghost_bytes += bytes;
        self.trim_ghosts();
    }

    pub(in crate::native::replay) fn transfer(&mut self, owner: u64, target: u64, inactive: bool) {
        self.remove(target);
        self.forget_ghost(target);
        if let Some(mut entry) = self.entries.remove(&owner) {
            self.probation.remove(&(entry.age, owner));
            self.hot.remove(&(entry.age, owner));
            self.canonical.remove(&(entry.age, owner));
            // The native allocation and its byte weight did not change.
            entry.inactive = inactive;
            self.entries.insert(target, entry);
            self.insert_order(target);
        }
        self.forget_ghost(owner);
    }

    fn forget_ghost(&mut self, serial: u64) -> bool {
        let Some((age, bytes)) = self.ghosts.remove(&serial) else {
            return false;
        };
        self.ghost_order.remove(&(age, serial));
        self.ghost_bytes -= bytes;
        true
    }

    fn trim_ghosts(&mut self) {
        // These are identities and byte weights, never retained native images,
        // shadows, leases or source proofs. Returned current-scene textures can
        // displace old hot images even after a probation-sized scan evicts them.
        while self.ghost_bytes > self.ghost_limit || self.ghosts.len() > 16384 {
            let Some(&(_, serial)) = self.ghost_order.first() else {
                break;
            };
            self.forget_ghost(serial);
        }
    }

    pub(in crate::native::replay) fn remove(&mut self, serial: u64) {
        if let Some(entry) = self.entries.remove(&serial) {
            self.probation.remove(&(entry.age, serial));
            self.hot.remove(&(entry.age, serial));
            self.canonical.remove(&(entry.age, serial));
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

    pub(in crate::native::replay) fn canonical_oldest(&self) -> impl Iterator<Item = u64> + '_ {
        self.canonical.iter().map(|&(_, serial)| serial)
    }

    fn insert_order(&mut self, serial: u64) {
        let entry = &self.entries[&serial];
        if entry.inactive {
            // Keeping a native image for a suspended command does not pin its
            // published CPU duplicate. Host pressure retains its own gate.
            self.canonical.insert((entry.age, serial));
            if self.residency_pins.contains(&serial) {
                return;
            }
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
