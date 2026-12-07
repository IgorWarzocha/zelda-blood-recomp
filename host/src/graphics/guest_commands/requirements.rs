//! Only live mutations of inputs consumed by this sealed list can revoke it.
use super::{BootFault, DeviceModes, fault};
use crate::graphics::guest_memory::ReadResources as Resources;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Requirements {
    pub modes: Option<DeviceModes>,
    storage_generation: Option<u64>,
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

    pub fn storage_descriptor_gen(&mut self, generation: u64) {
        if !self.streaming {
            self.storage_generation = Some(generation);
        }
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
            if let Some(generation) = child.storage_generation {
                self.storage_generation = Some(generation);
            }
        }
        if let Some(modes) = child.modes {
            self.modes(modes)?;
        }
        Ok(())
    }

    pub fn current(&self, resources: &Resources) -> bool {
        self.storage_generation
            .is_none_or(|generation| generation == resources.storage_descriptor_gen())
            && self.holes.values().all(nvn::MapVacancy::current)
    }
}
