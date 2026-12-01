//! Only live mutations of inputs consumed by this sealed list can revoke it.
use super::{BootFault, DeviceModes, fault};
use crate::graphics::guest_memory::{
    DescriptorIdentity, DescriptorWitness, ReadResources as Resources,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Requirements {
    pub modes: Option<DeviceModes>,
    pools: BTreeMap<DescriptorIdentity, DescriptorWitness>,
    holes: BTreeMap<usize, nvn::MapVacancy>,
    mappings: BTreeMap<usize, nvn::MapWitness>,
    contextual: bool,
    streaming: bool,
}

impl Requirements {
    pub fn stream(&mut self) {
        self.streaming = true;
    }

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
        if self.streaming {
            return Ok(());
        }
        for input in inputs {
            let key = input.key();
            use std::collections::btree_map::Entry;
            match self.pools.entry(input.identity()) {
                Entry::Vacant(entry) => {
                    entry.insert(input.clone());
                }
                Entry::Occupied(entry) if entry.get().key() != key => {
                    return Err(fault(
                        "NVN descriptor dependency changed while recording a list",
                    ));
                }
                Entry::Occupied(_) => {}
            }
        }
        Ok(())
    }

    pub fn holes(&mut self, holes: &[nvn::MapVacancy]) {
        if self.streaming {
            return;
        }
        for hole in holes {
            self.holes
                .entry(hole.identity())
                .or_insert_with(|| hole.clone());
        }
    }

    pub fn mappings(&mut self, witnesses: impl IntoIterator<Item = nvn::MapWitness>) {
        if !self.streaming {
            for witness in witnesses {
                self.mappings.entry(witness.identity()).or_insert(witness);
            }
        }
    }

    pub fn mappings_current(&self) -> bool {
        self.mappings.values().all(nvn::MapWitness::current)
    }

    pub fn mapping_count(&self) -> usize {
        self.mappings.len()
    }

    pub fn include(&mut self, child: &Self) -> Result<(), BootFault> {
        self.contextual |= child.contextual;
        if !self.streaming {
            self.mappings(child.mappings.values().cloned());
            self.holes
                .extend(child.holes.iter().map(|(&id, v)| (id, v.clone())));
        }
        if let Some(modes) = child.modes {
            self.modes(modes)?;
        }
        if !self.streaming {
            for proof in child.pools.values() {
                self.bind(std::slice::from_ref(proof))?;
            }
        }
        Ok(())
    }

    pub fn current(&self, _resources: &Resources) -> bool {
        self.holes.values().all(nvn::MapVacancy::current)
    }

    pub fn descriptor_witnesses(&self) -> impl Iterator<Item = &DescriptorWitness> {
        self.pools.values()
    }
}
