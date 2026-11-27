//! Qualify the invocation's real gate equivalence once. Tape candidates lend
//! their recorded positions, never the old invocation's private result leases.
use super::super::stream::Entry;
use crate::commands::Op;
use std::collections::HashMap;

const NONE: u32 = u32::MAX;

#[derive(Default)]
pub(super) struct Gates {
    pub(super) first: Vec<usize>,
    slots: Vec<u32>,
}

impl Gates {
    pub(super) fn slot(&self, at: usize) -> Option<u32> {
        self.slots.get(at).copied().filter(|&slot| slot != NONE)
    }
}

pub(super) struct Capture {
    gates: Gates,
    identities: Option<HashMap<usize, u32>>,
    len: usize,
}

impl Capture {
    pub(super) fn new(len: usize) -> Self {
        Self {
            gates: Gates::default(),
            identities: None,
            len,
        }
    }

    pub(super) fn observe(&mut self, at: usize, entry: Entry<'_>) {
        let key = match entry.op {
            Op::Compare(compare) => Some(compare.gate_identity()),
            Op::Launch(_) => entry.gate.map(|gate| gate as *const _ as usize),
            _ => None,
        };
        if let Some(key) = key {
            if self.gates.slots.is_empty() {
                self.gates.slots = Vec::with_capacity(self.len);
                self.gates.slots.resize(at, NONE);
            }
            let slot = *self
                .identities
                .get_or_insert_with(HashMap::new)
                .entry(key)
                .or_insert_with(|| {
                    let slot = u32::try_from(self.gates.first.len()).expect("tape gate ordinal");
                    self.gates.first.push(at);
                    slot
                });
            self.gates.slots.push(slot);
        } else if !self.gates.slots.is_empty() {
            self.gates.slots.push(NONE);
        }
    }

    pub(super) fn finish(self) -> Gates {
        self.gates
    }
}
