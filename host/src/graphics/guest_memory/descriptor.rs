//! Descriptor identities follow the 32-byte physical slot, including aliases.
use super::{pool::Pool, *};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};
mod cache;
pub(in crate::graphics) use cache::Cached;
pub(super) use cache::Generation;

type Slot = (u64, u64);

#[derive(Clone)]
pub(in crate::graphics) struct DescriptorPool(Arc<Directory>);

/// A sealed packet names the generations it consulted without owning them.
#[derive(Clone)]
pub(in crate::graphics) struct DescriptorWitness {
    key: [u64; 3],
    indices: [Option<Weak<cache::Index>>; 3],
}

pub(in crate::graphics) struct DescriptorStamp<'a> {
    pool: &'a DescriptorPool,
    generations: [Option<&'a Generation>; 3],
}

impl DescriptorStamp<'_> {
    pub fn key(&self) -> [u64; 3] {
        let [backing, virtual_slots, virtual_map] = self.generations;
        [
            self.pool.identity(),
            virtual_slots.or(backing).map_or(0, Generation::number),
            virtual_map.map_or(0, Generation::number),
        ]
    }

    pub fn witness(&self) -> DescriptorWitness {
        DescriptorWitness {
            key: self.key(),
            indices: self
                .generations
                .map(|generation| generation.map(Generation::witness)),
        }
    }
}

impl DescriptorWitness {
    pub fn key(&self) -> [u64; 3] {
        self.key
    }
}

struct Directory {
    pool: Arc<Pool>,
    identity: u64,
    offset: u64,
    count: u32,
    sampler: bool,
}

type Sampler = [u8; 44];

enum Registered {
    Texture(TextureBinding),
    Sampler(Sampler),
}

impl Registered {
    fn same_binding(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sampler(a), Self::Sampler(b)) => a == b,
            (Self::Texture(a), Self::Texture(b)) => a.same_descriptor(b),
            _ => false,
        }
    }
}

#[derive(Default)]
pub(super) struct Descriptors {
    objects: BTreeMap<u64, DescriptorPool>,
    slots: BTreeMap<Slot, Registered>,
    physical: BTreeMap<u64, Generation>,
    virtual_slots: Generation,
    next_pool: u64,
}

impl Descriptors {
    pub fn install_backing(&mut self, serial: u64) {
        self.physical.insert(serial, Generation::default());
    }

    pub fn retire(&mut self, serial: u64) -> Result<(), BootFault> {
        self.physical.remove(&serial);
        let next = add(self.virtual_slots.number(), 1)?;
        let before = self.slots.len();
        let mut external = 0;
        self.slots.retain(|&(directory, _), entry| {
            if directory == serial {
                return false;
            }
            if matches!(entry, Registered::Texture(t) if t.backing_serial() == serial) {
                // The descriptor storage survived its target. Invalidate the
                // owning directory, including sparse shader/list snapshots.
                self.physical.get_mut(&directory).unwrap().advance(next);
                external += 1;
                return false;
            }
            true
        });
        if self.slots.len() != before {
            self.virtual_slots.advance(next);
        }
        if external != 0 {
            eprintln!("nvn: memory pool retirement invalidated {external} external texture slots");
        }
        Ok(())
    }

    fn register(&mut self, slot: Slot, value: Registered) -> Result<(), BootFault> {
        if self
            .slots
            .get(&slot)
            .is_some_and(|current| current.same_binding(&value))
        {
            return Ok(());
        }
        let next = add(self.virtual_slots.number(), 1)?;
        self.physical.get_mut(&slot.0).unwrap().advance(next);
        self.virtual_slots.advance(next);
        self.slots.insert(slot, value);
        Ok(())
    }
}

impl DescriptorPool {
    pub fn identity(&self) -> u64 {
        self.0.identity
    }

    pub fn count(&self) -> u32 {
        self.0.count
    }
}

impl Resources {
    pub(in crate::graphics) fn descriptor_witness(
        &self,
        pool: &DescriptorPool,
    ) -> DescriptorWitness {
        self.descriptor_stamp(pool).witness()
    }

    pub(in crate::graphics) fn descriptor_stamp<'a>(
        &'a self,
        pool: &'a DescriptorPool,
    ) -> DescriptorStamp<'a> {
        let backing = self.descriptors.physical.get(&pool.0.pool.serial);
        let virtual_slots = pool
            .0
            .pool
            .is_virtual()
            .then_some(&self.descriptors.virtual_slots);
        let virtual_map = pool
            .0
            .pool
            .is_virtual()
            .then_some(&self.pools.descriptor_map);
        DescriptorStamp {
            pool,
            generations: [backing, virtual_slots, virtual_map],
        }
    }

    pub(in crate::graphics) fn descriptor_pool(
        &self,
        address: u64,
        sampler: bool,
    ) -> Result<DescriptorPool, BootFault> {
        self.descriptors
            .objects
            .get(&address)
            .filter(|p| p.0.sampler == sampler && p.0.pool.is_live())
            .cloned()
            .ok_or_else(|| fault(("unknown NVN descriptor pool", address, sampler)))
    }

    fn descriptor_slot(&self, pool: &DescriptorPool, index: u32) -> Result<Slot, BootFault> {
        let d = &pool.0;
        if !d.pool.is_live() {
            return Err(fault(("retired NVN descriptor backing", d.identity)));
        }
        if index >= d.count {
            return Err(fault(("NVN descriptor index outside pool", index, d.count)));
        }
        let offset = d.offset + 32 * u64::from(index);
        if d.pool.is_virtual() {
            return self.pools.slot(d.pool.address + offset);
        }
        Ok((d.pool.serial, offset))
    }

    pub(in crate::graphics) fn texture_descriptor(
        &self,
        pool: &DescriptorPool,
        slot: u32,
        _image: bool,
    ) -> Result<Option<TextureBinding>, BootFault> {
        let slot = self.descriptor_slot(pool, slot)?;
        Ok(match self.descriptors.slots.get(&slot) {
            Some(Registered::Texture(texture)) => Some(texture.clone()),
            _ => None,
        })
    }

    pub(in crate::graphics) fn unregistered_tic_zero(
        &self,
        pool: &DescriptorPool,
    ) -> Result<Option<u64>, BootFault> {
        if pool.0.sampler || pool.count() == 0 {
            return Ok(None);
        }
        let key = self.descriptor_slot(pool, 0)?;
        Ok((!self.descriptors.slots.contains_key(&key))
            .then_some(pool.0.pool.address + pool.0.offset))
    }

    pub(in crate::graphics) fn sampler_descriptor(
        &self,
        pool: &DescriptorPool,
        slot: u32,
    ) -> Result<Option<Sampler>, BootFault> {
        let slot = self.descriptor_slot(pool, slot)?;
        Ok(match self.descriptors.slots.get(&slot) {
            Some(Registered::Sampler(sampler)) => Some(*sampler),
            _ => None,
        })
    }

    fn registered_slots(&self, pool: &DescriptorPool) -> impl Iterator<Item = (u32, &Registered)> {
        let d = &pool.0;
        let start = d.pool.address + d.offset;
        self.pools
            .descriptor_spans(&d.pool, d.offset, u64::from(d.count) * 32)
            .into_iter()
            .flat_map(move |(address, serial, offset, size)| {
                self.descriptors
                    .slots
                    .range((serial, offset)..(serial, offset + size))
                    .map(move |(&(_, slot), value)| {
                        (((address - start + slot - offset) / 32) as u32, value)
                    })
            })
    }

    pub(in crate::graphics) fn texture_descriptors(
        &self,
        pool: &DescriptorPool,
    ) -> Vec<(u32, TextureBinding)> {
        self.registered_slots(pool)
            .filter_map(|(i, v)| match v {
                Registered::Texture(t) => Some((i, t.clone())),
                _ => None,
            })
            .collect()
    }

    pub(in crate::graphics) fn sampler_descriptors(
        &self,
        pool: &DescriptorPool,
    ) -> Vec<(u32, Sampler)> {
        self.registered_slots(pool)
            .filter_map(|(i, v)| match v {
                Registered::Sampler(t) => Some((i, *t)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn descriptor_call(
        &mut self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let (sampler, op) = if let Some(op) = name.strip_prefix("nvnSamplerPool") {
            (true, op)
        } else if let Some(op) = name.strip_prefix("nvnTexturePool") {
            (false, op)
        } else {
            return Ok(false);
        };
        let x = call.cpu.x;
        match op {
            "Initialize" => {
                let limit = if sampler { 1 << 12 } else { 1 << 20 };
                let count = x[3] as u32;
                if count == 0 || count > limit || x[2] % 32 != 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                let address = self.pool_range(x[1], x[2], u64::from(count) * 32)?;
                if address % 32 != 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                let pool = self.pools.get(x[1])?.clone();
                let mut object = [0; 24];
                put64(&mut object, 0, x[1]);
                put64(&mut object, 8, x[2]);
                put32(&mut object, 16, count);
                let identity = add(self.descriptors.next_pool, 1)?;
                call.write(x[0], &object)?;
                self.descriptors.objects.insert(
                    x[0],
                    DescriptorPool(Arc::new(Directory {
                        pool,
                        identity,
                        offset: x[2],
                        count,
                        sampler,
                    })),
                );
                self.descriptors.next_pool = identity;
                call.cpu.x[0] = 1;
            }
            "Finalize" => {
                call.write(x[0], &[0; 24])?;
                self.descriptors.objects.remove(&x[0]);
            }
            "RegisterTexture" | "RegisterImage" | "RegisterSampler" | "RegisterSamplerBuilder" => {
                let pool = self.descriptor_pool(x[0], sampler)?;
                let slot = self.descriptor_slot(&pool, x[1] as u32)?;
                let entry = if sampler {
                    Registered::Sampler(super::super::guest_shaders::sampler_parameters(
                        call,
                        x[2],
                        op.ends_with("Builder"),
                    )?)
                } else {
                    Registered::Texture(self.texture(x[2], x[3])?)
                };
                self.descriptors.register(slot, entry)?;
            }
            "GetMemoryPool" => call.cpu.x[0] = u64_at(&call.read(add(x[0], 0)?, 8)?, 0),
            "GetMemoryOffset" => call.cpu.x[0] = u64_at(&call.read(add(x[0], 8)?, 8)?, 0),
            "GetSize" => call.cpu.x[0] = u32_at(&call.read(add(x[0], 16)?, 4)?, 0).into(),
            "SetDebugLabel" => {}
            _ => return Err(unsupported(name, "descriptor operation")),
        }
        Ok(true)
    }
}
