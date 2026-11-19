//! Only live mutations of inputs consumed by this sealed list can revoke it.
use super::{BootFault, DeviceModes, fault};
use crate::graphics::guest_memory::{DescriptorWitness, Resources};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Requirements {
    pub modes: Option<DeviceModes>,
    pools: BTreeMap<u64, DescriptorWitness>,
    contextual: bool,
}

impl Requirements {
    pub fn contextual(&mut self) {
        self.contextual = true;
    }

    pub fn is_static(&self) -> bool {
        !self.contextual
    }

    pub fn modes(&mut self, next: DeviceModes) -> Result<(), BootFault> {
        if self.modes.is_some_and(|prior| prior != next) {
            return Err(fault("conflicting NVN raster modes in a recorded list"));
        }
        self.modes = Some(next);
        Ok(())
    }

    pub fn bind(&mut self, inputs: &[DescriptorWitness]) -> Result<(), BootFault> {
        for input in inputs {
            let key = input.key();
            use std::collections::btree_map::Entry;
            match self.pools.entry(key[0]) {
                Entry::Vacant(entry) => {
                    entry.insert(input.clone());
                }
                Entry::Occupied(entry) if entry.get().key() != key => {
                    return Err(fault(
                        "NVN descriptor directory changed while recording a list",
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        Ok(())
    }

    pub fn include(&mut self, child: &Self) -> Result<(), BootFault> {
        self.contextual |= child.contextual;
        if let Some(modes) = child.modes {
            self.modes(modes)?;
        }
        for proof in child.pools.values() {
            self.bind(std::slice::from_ref(proof))?;
        }
        Ok(())
    }

    pub fn validate(&self, resources: &Resources) -> Result<(), BootFault> {
        if !self.current(resources) {
            return Err(fault(
                "NVN descriptor registration changed after native list sealing",
            ));
        }
        Ok(())
    }

    pub fn current(&self, resources: &Resources) -> bool {
        self.pools.values().all(|proof| proof.current(resources))
    }
}
