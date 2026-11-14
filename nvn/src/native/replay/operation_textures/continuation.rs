//! Residency-only pins survive a suspended command, never its CPU/GPU proofs.
use std::collections::{HashMap, HashSet};
type Command = (u64, u64, usize);

#[derive(Default)]
pub(super) struct Continuations {
    commands: HashMap<Command, HashSet<u64>>,
    references: HashMap<u64, usize>,
}

impl Continuations {
    pub(super) fn pin(&mut self, command: Command, serial: u64) {
        if self.commands.entry(command).or_default().insert(serial) {
            *self.references.entry(serial).or_default() += 1;
        }
    }

    pub(super) fn contains(&self, serial: u64) -> bool {
        self.references.contains_key(&serial)
    }

    pub(super) fn finish(&mut self, command: Command) -> Vec<u64> {
        let mut released = Vec::new();
        if let Some(serials) = self.commands.remove(&command) {
            for serial in serials {
                let count = self
                    .references
                    .get_mut(&serial)
                    .expect("texture continuation reference");
                *count -= 1;
                if *count == 0 {
                    self.references.remove(&serial);
                    released.push(serial);
                }
            }
        }
        released
    }

    pub(super) fn transfer(&mut self, owner: u64, target: u64) {
        if !self.references.contains_key(&owner) {
            return;
        }
        self.references.remove(&owner);
        for serials in self.commands.values_mut() {
            if serials.remove(&owner) && serials.insert(target) {
                *self.references.entry(target).or_default() += 1;
            }
        }
    }

    pub(super) fn clear(&mut self) -> Vec<u64> {
        self.commands.clear();
        self.references.drain().map(|(serial, _)| serial).collect()
    }
}
