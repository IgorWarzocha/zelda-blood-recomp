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
    backing: u64,
    slot: Option<Slot>,
    virtual_pool: bool,
    pub(super) indices: [Option<Weak<cache::Index>>; 3],
}

pub(in crate::graphics) struct DescriptorStamp(DescriptorWitness);

impl DescriptorStamp {
    pub(super) fn new(pool: &DescriptorPool, generations: [Option<&GenerationStamp>; 3]) -> Self {
        let [backing, virtual_slots, virtual_map] = generations;
        Self(DescriptorWitness {
            identity: DescriptorIdentity::Directory(pool.identity()),
            backing: pool.0.pool.serial,
            slot: None,
            virtual_pool: pool.0.pool.is_virtual(),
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

#[derive(Clone)]
pub(super) struct Qualification {
    key: [u64; 3],
    backing: u64,
    slot: Option<Slot>,
    virtual_pool: bool,
    indices: [Option<Weak<cache::Index>>; 3],
}

impl Qualification {
    pub(super) fn current(&self, book: &Book, mapping: &GenerationStamp) -> bool {
        let Some(backing) = book.physical.get(&self.backing) else {
            return false;
        };
        if self.key[2] != if self.virtual_pool { mapping.number } else { 0 } {
            return false;
        }
        let same = |at: usize, expected: Option<&Weak<cache::Index>>| match (
            self.indices[at].as_ref(),
            expected,
        ) {
            (Some(actual), Some(expected)) => Weak::ptr_eq(actual, expected),
            (None, None) => true,
            _ => false,
        };
        if !same(2, self.virtual_pool.then_some(&mapping.index)) {
            return false;
        }
        match self.slot {
            Some(slot) => {
                let Some(entry) = book.slots.get(&slot) else {
                    return false;
                };
                entry.generation.number() == self.key[1]
                    && same(0, Some(&entry.generation.witness()))
                    && same(1, self.virtual_pool.then_some(&backing.index))
            }
            None => {
                self.key[1]
                    == if self.virtual_pool {
                        book.virtual_slots.number
                    } else {
                        backing.number
                    }
                    && same(0, Some(&backing.index))
                    && same(1, self.virtual_pool.then_some(&book.virtual_slots.index))
            }
        }
    }
}

impl DescriptorWitness {
    pub(super) fn current(&self, book: &Book, mapping: &GenerationStamp) -> bool {
        let Some(backing) = book.physical.get(&self.backing) else {
            return false;
        };
        if self.key[2] != if self.virtual_pool { mapping.number } else { 0 } {
            return false;
        }
        let same = |at: usize, expected: Option<&Weak<cache::Index>>| match (
            self.indices[at].as_ref(),
            expected,
        ) {
            (Some(actual), Some(expected)) => Weak::ptr_eq(actual, expected),
            (None, None) => true,
            _ => false,
        };
        if !same(2, self.virtual_pool.then_some(&mapping.index)) {
            return false;
        }
        match self.slot {
            Some(slot) => {
                let Some(entry) = book.slots.get(&slot) else {
                    return false;
                };
                entry.generation.number() == self.key[1]
                    && same(0, Some(&entry.generation.witness()))
                    && same(1, self.virtual_pool.then_some(&backing.index))
            }
            None => {
                self.key[1]
                    == if self.virtual_pool {
                        book.virtual_slots.number
                    } else {
                        backing.number
                    }
                    && same(0, Some(&backing.index))
                    && same(1, self.virtual_pool.then_some(&book.virtual_slots.index))
            }
        }
    }

    pub(super) fn qualification(&self) -> Qualification {
        Qualification {
            key: self.key,
            backing: self.backing,
            slot: self.slot,
            virtual_pool: self.virtual_pool,
            indices: self.indices.clone(),
        }
    }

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
            backing: pool.0.pool.serial,
            slot: Some(slot),
            virtual_pool,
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
