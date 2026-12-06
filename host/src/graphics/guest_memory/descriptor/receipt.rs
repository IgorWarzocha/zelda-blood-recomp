//! Typed descriptor dependencies retain only the generations a consumer read.
use super::*;
use std::sync::Weak;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::graphics) enum DescriptorIdentity {
    Directory(u64),
    Class { pool: u64, class: u8 },
    Slot { pool: u64, index: u32 },
    SlotBucket { pool: u64, phys: u64, bucket: u16 },
}

#[derive(Clone, Copy)]
enum WitnessKind {
    Directory { sampler: bool },
    Class(u8),
    Slot(Slot),
    SlotBucket { phys: u64, bucket: u16 },
}

/// A sealed packet names the generations it consulted without owning them.
#[derive(Clone)]
pub(in crate::graphics) struct DescriptorWitness {
    identity: DescriptorIdentity,
    key: [u64; 3],
    backing: u64,
    kind: WitnessKind,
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
            kind: WitnessKind::Directory {
                sampler: pool.0.sampler,
            },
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
    kind: WitnessKind,
    virtual_pool: bool,
    indices: [Option<Weak<cache::Index>>; 3],
}

fn current_indices(
    key: [u64; 3],
    backing_serial: u64,
    kind: WitnessKind,
    virtual_pool: bool,
    indices: &[Option<Weak<cache::Index>>; 3],
    book: &Book,
    mapping: &GenerationStamp,
) -> bool {
    let Some(backing) = book.physical.get(&backing_serial) else {
        return false;
    };
    if key[2] != if virtual_pool { mapping.number } else { 0 } {
        return false;
    }
    let same =
        |at: usize, expected: Option<&Weak<cache::Index>>| match (indices[at].as_ref(), expected) {
            (Some(actual), Some(expected)) => Weak::ptr_eq(actual, expected),
            (None, None) => true,
            _ => false,
        };
    if !same(2, virtual_pool.then_some(&mapping.index)) {
        return false;
    }
    match kind {
        WitnessKind::Slot(slot) => {
            let Some(entry) = book.slots.get(&slot) else {
                return false;
            };
            entry.generation.number() == key[1]
                && indices[0]
                    .as_ref()
                    .zip(entry.generation.index_ptr())
                    .is_some_and(|(actual, expected)| std::ptr::eq(actual.as_ptr(), expected))
                && same(1, virtual_pool.then_some(&backing.retired.index))
        }
        WitnessKind::SlotBucket { phys, bucket } => {
            let phys = if phys == backing_serial {
                backing
            } else {
                let Some(phys) = book.physical.get(&phys) else {
                    return false;
                };
                phys
            };
            let stamp = phys.bucket_stamp(usize::from(bucket));
            stamp.number == key[1]
                && same(0, Some(&stamp.index))
                && same(1, virtual_pool.then_some(&backing.retired.index))
        }
        WitnessKind::Class(class) => {
            let stamp = if virtual_pool {
                &book.virtual_slots.classes[usize::from(class)]
            } else {
                &backing.classes[usize::from(class)]
            };
            key[1] == stamp.number
                && same(
                    0,
                    Some(if virtual_pool {
                        &backing.retired.index
                    } else {
                        &stamp.index
                    }),
                )
                && same(1, virtual_pool.then_some(&stamp.index))
        }
        WitnessKind::Directory { sampler } => {
            let backing_stamp = if virtual_pool {
                &backing.retired
            } else {
                backing.all_stamp(sampler)
            };
            let virtual_stamp = book.virtual_slots.all_stamp(sampler);
            key[1]
                == if virtual_pool {
                    virtual_stamp.number
                } else {
                    backing_stamp.number
                }
                && same(0, Some(&backing_stamp.index))
                && same(1, virtual_pool.then_some(&virtual_stamp.index))
        }
    }
}

impl Qualification {
    pub(super) fn current(&self, book: &Book, mapping: &GenerationStamp) -> bool {
        current_indices(
            self.key,
            self.backing,
            self.kind,
            self.virtual_pool,
            &self.indices,
            book,
            mapping,
        )
    }
}

impl DescriptorWitness {
    pub(super) fn current(&self, book: &Book, mapping: &GenerationStamp) -> bool {
        current_indices(
            self.key,
            self.backing,
            self.kind,
            self.virtual_pool,
            &self.indices,
            book,
            mapping,
        )
    }

    pub(super) fn qualification(&self) -> Qualification {
        Qualification {
            key: self.key,
            backing: self.backing,
            kind: self.kind,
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
    /// bucket or directory ownership so later membership changes still invalidate them.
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
            Some(&backing.retired)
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
            kind: WitnessKind::Slot(slot),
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

    /// Scoped witness for an absent/null/incompatible slot: invalidates whenever
    /// any slot sharing its physical bucket changes, without coupling to unrelated slots.
    pub(in crate::graphics) fn descriptor_slot_bucket_witness(
        &self,
        pool: &DescriptorPool,
        index: u32,
    ) -> Result<Option<DescriptorWitness>, BootFault> {
        if index >= pool.count() {
            return Ok(None);
        }
        let slot = self.descriptor_slot(pool, index)?;
        let Some(phys) = self.descriptors.physical.get(&slot.0) else {
            return Ok(None);
        };
        let bucket = book::slot_bucket(slot.1);
        let stamp = phys.bucket_stamp(bucket);
        let virtual_pool = pool.0.pool.is_virtual();
        let backing = if virtual_pool {
            let Some(backing) = self.descriptors.physical.get(&pool.0.pool.serial) else {
                return Ok(None);
            };
            Some(&backing.retired)
        } else {
            None
        };
        let map = virtual_pool.then_some(&self.pools.mapping);
        Ok(Some(DescriptorWitness {
            identity: DescriptorIdentity::SlotBucket {
                pool: pool.identity(),
                phys: slot.0,
                bucket: bucket as u16,
            },
            backing: pool.0.pool.serial,
            kind: WitnessKind::SlotBucket {
                phys: slot.0,
                bucket: bucket as u16,
            },
            virtual_pool,
            key: [pool.identity(), stamp.number, map.map_or(0, |g| g.number)],
            indices: [
                Some(stamp.index.clone()),
                backing.map(|g| g.index.clone()),
                map.map(|g| g.index.clone()),
            ],
        }))
    }

    /// Scoped witness for one coarse texture class in a texture pool: invalidates
    /// only when a texture matching `class` is registered, replaced, or retired.
    pub(in crate::graphics) fn descriptor_class_witness(
        &self,
        pool: &DescriptorPool,
        class: u8,
    ) -> Option<DescriptorWitness> {
        let class_idx = usize::from(class);
        if class_idx >= book::TEXTURE_CLASS_COUNT {
            return None;
        }
        let backing = self.descriptors.physical.get(&pool.0.pool.serial)?;
        let virtual_pool = pool.0.pool.is_virtual();
        let stamp = if virtual_pool {
            &self.descriptors.virtual_slots.classes[class_idx]
        } else {
            &backing.classes[class_idx]
        };
        let map = virtual_pool.then_some(&self.pools.mapping);
        Some(DescriptorWitness {
            identity: DescriptorIdentity::Class {
                pool: pool.identity(),
                class,
            },
            backing: pool.0.pool.serial,
            kind: WitnessKind::Class(class),
            virtual_pool,
            key: [pool.identity(), stamp.number, map.map_or(0, |g| g.number)],
            indices: if virtual_pool {
                [
                    Some(backing.retired.index.clone()),
                    Some(stamp.index.clone()),
                    map.map(|g| g.index.clone()),
                ]
            } else {
                [Some(stamp.index.clone()), None, None]
            },
        })
    }
}
