//! Typed descriptor dependencies retain only the generations a consumer read.
use super::*;
use std::sync::Weak;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::graphics) enum DescriptorIdentity {
    Directory(u64),
    Slot { pool: u64, index: u32 },
}

/// A sealed packet names the generations it consulted without owning them.
#[derive(Clone)]
pub(in crate::graphics) struct DescriptorWitness {
    identity: DescriptorIdentity,
    key: [u64; 3],
    pub(super) indices: [Option<Weak<cache::Index>>; 3],
}

pub(in crate::graphics) struct DescriptorStamp(DescriptorWitness);

impl DescriptorStamp {
    pub(super) fn new(pool: &DescriptorPool, generations: [Option<&GenerationStamp>; 3]) -> Self {
        let [backing, virtual_slots, virtual_map] = generations;
        Self(DescriptorWitness {
            identity: DescriptorIdentity::Directory(pool.identity()),
            key: [
                pool.identity(),
                virtual_slots.or(backing).map_or(0, |g| g.number),
                virtual_map.map_or(0, |g| g.number),
            ],
            indices: generations.map(|generation| generation.map(|g| g.index.clone())),
        })
    }

    pub fn witness(&self) -> DescriptorWitness {
        self.0.clone()
    }
}

impl DescriptorWitness {
    pub fn identity(&self) -> DescriptorIdentity {
        self.identity
    }

    pub fn key(&self) -> [u64; 3] {
        self.key
    }
}

impl ReadOwners {
    /// Only an existing typed slot can qualify. Missing/null selections keep
    /// directory ownership so later membership changes still invalidate them.
    pub(in crate::graphics) fn descriptor_slot_witness(
        &self,
        pool: &DescriptorPool,
        index: u32,
    ) -> Result<Option<DescriptorWitness>, BootFault> {
        let slot = self.descriptor_slot(pool, index)?;
        let Some(entry) = self.descriptors.slots.get(&slot) else {
            return Ok(None);
        };
        let kind_matches = matches!(
            (&entry.value, pool.0.sampler),
            (Registered::Sampler(_), true) | (Registered::Texture(_), false)
        );
        if !kind_matches {
            return Ok(None);
        }
        let virtual_pool = pool.0.pool.is_virtual();
        let backing = if virtual_pool {
            let Some(backing) = self.descriptors.physical.get(&pool.0.pool.serial) else {
                return Ok(None);
            };
            Some(backing)
        } else {
            None
        };
        let map = virtual_pool.then_some(&self.pools.mapping);
        Ok(Some(DescriptorWitness {
            identity: DescriptorIdentity::Slot {
                pool: pool.identity(),
                index,
            },
            key: [
                pool.identity(),
                entry.generation.number(),
                map.map_or(0, |g| g.number),
            ],
            indices: [
                Some(entry.generation.witness()),
                backing.map(|g| g.index.clone()),
                map.map(|g| g.index.clone()),
            ],
        }))
    }
}
