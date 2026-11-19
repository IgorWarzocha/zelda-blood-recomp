//! Scan-resistant residency: one-touch streams yield before reused images.
use crate::native::fast_map::FastMap;
use std::collections::BTreeSet;

struct Entry {
    age: u64,
    bytes: u64,
    hot: bool,
}

#[derive(Default)]
pub(in crate::native::replay) struct Index {
    probation: BTreeSet<(u64, u64)>,
    hot: BTreeSet<(u64, u64)>,
    canonical: BTreeSet<(u64, u64)>,
    residency_pins: FastMap<u64, ()>,
    entries: FastMap<u64, Entry>,
    hot_bytes: u64,
    hot_limit: u64,
    ghosts: FastMap<u64, (u64, u64)>,
    ghost_order: BTreeSet<(u64, u64)>,
    ghost_bytes: u64,
    ghost_limit: u64,
    eviction_clock: u64,
}

impl Index {
    pub(in crate::native::replay) fn budget(
        &mut self,
        bytes: u64,
        protected: impl Fn(u64) -> bool,
    ) {
        // Bound the reused set by bytes, not wrapper count: decoded ASTC images
        // differ wildly in size. Probation still has room to establish reuse.
        self.hot_limit = bytes - bytes / 4;
        self.ghost_limit = bytes;
        self.trim_ghosts();
        self.rebalance(protected);
    }

    pub(in crate::native::replay) fn track(&mut self, serial: u64, age: u64, bytes: u64) {
        assert!(
            self.entries
                .insert(
                    serial,
                    Entry {
                        age,
                        bytes,
                        hot: false
                    }
                )
                .is_none()
        );
        self.canonical.insert((age, serial));
        self.probation.insert((age, serial));
    }

    pub(in crate::native::replay) fn touch(&mut self, serial: u64, age: u64) {
        // Protection and pin lifetimes do not change recency. Only a real
        // view resolution ages an entry or promotes it out of probation.
        let returned = self.forget_ghost(serial);
        let entry = self
            .entries
            .get_mut(&serial)
            .expect("allocated texture in residency order");
        let hot = returned || entry.hot || entry.age != age;
        if entry.age == age && entry.hot == hot {
            return;
        }
        if entry.age != age {
            self.canonical.remove(&(entry.age, serial));
            self.canonical.insert((age, serial));
        }
        if entry.hot {
            self.hot.remove(&(entry.age, serial));
        } else {
            self.probation.remove(&(entry.age, serial));
            if hot {
                self.hot_bytes += entry.bytes;
            }
        }
        let order = if hot {
            &mut self.hot
        } else {
            &mut self.probation
        };
        order.insert((age, serial));
        entry.age = age;
        entry.hot = hot;
    }

    pub(in crate::native::replay) fn pin(&mut self, serial: u64) {
        self.residency_pins.insert(serial, ());
    }

    pub(in crate::native::replay) fn unpin(&mut self, serial: u64) {
        self.residency_pins.remove(&serial);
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

    pub(in crate::native::replay) fn transfer(&mut self, owner: u64, target: u64) {
        self.remove(target);
        self.forget_ghost(target);
        if let Some(entry) = self.entries.remove(&owner) {
            let order = if entry.hot {
                &mut self.hot
            } else {
                &mut self.probation
            };
            order.remove(&(entry.age, owner));
            order.insert((entry.age, target));
            self.canonical.remove(&(entry.age, owner));
            self.canonical.insert((entry.age, target));
            // The native allocation and its byte weight did not change.
            self.entries.insert(target, entry);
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
            let order = if entry.hot {
                &mut self.hot
            } else {
                &mut self.probation
            };
            order.remove(&(entry.age, serial));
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
            .filter(|serial| !self.residency_pins.contains_key(serial))
    }

    pub(in crate::native::replay) fn canonical_oldest(&self) -> impl Iterator<Item = u64> + '_ {
        self.canonical.iter().map(|&(_, serial)| serial)
    }

    pub(in crate::native::replay) fn rebalance(&mut self, protected: impl Fn(u64) -> bool) {
        while self.hot_bytes > self.hot_limit {
            let Some(&(age, serial)) = self.hot.iter().find(|&&(_, serial)| {
                !protected(serial) && !self.residency_pins.contains_key(&serial)
            }) else {
                break;
            };
            self.hot.remove(&(age, serial));
            let entry = self.entries.get_mut(&serial).unwrap();
            self.hot_bytes -= entry.bytes;
            entry.hot = false;
            self.probation.insert((age, serial));
        }
    }
}
