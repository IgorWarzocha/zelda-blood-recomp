//! Descriptor identities follow the 32-byte physical slot, including aliases.
use super::{pool::Pool, *};
use std::{collections::BTreeMap, sync::Arc};
mod book;
mod cache;
mod pages;
mod receipt;
mod retirement {
    //! Live descriptor membership changes with registration, not each retiring pool.
    //! Admitted books keep their original slots and resource owners independently.
    use super::*;
    use std::collections::BTreeSet;

    #[derive(Default)]
    pub(super) struct Index {
        dependents: BTreeMap<u64, BTreeSet<Slot>>,
        slots: usize,
    }

    impl Index {
        fn dependencies(slot: Slot, value: &Registered) -> impl Iterator<Item = u64> {
            let texture = match value {
                Registered::Texture(texture) => Some(texture.backing_serial()),
                Registered::Sampler(_) => None,
            };
            std::iter::once(slot.0).chain(texture.filter(|&serial| serial != slot.0))
        }

        pub(super) fn insert(&mut self, slot: Slot, value: &Registered) {
            for serial in Self::dependencies(slot, value) {
                self.dependents.entry(serial).or_default().insert(slot);
            }
            self.slots += 1;
        }

        pub(super) fn remove(&mut self, slot: Slot, value: &Registered) {
            for serial in Self::dependencies(slot, value) {
                if let Some(slots) = self.dependents.get_mut(&serial) {
                    slots.remove(&slot);
                    if slots.is_empty() {
                        self.dependents.remove(&serial);
                    }
                }
            }
            self.slots -= 1;
        }
    }

    impl Descriptors {
        pub fn retire(&mut self, serial: u64) -> Result<(), BootFault> {
            self.physical.remove(&serial);
            let next = add(self.virtual_slots.number(), 1)?;
            let registered = self.retiring.slots;
            let removed = self.retiring.dependents.remove(&serial).unwrap_or_default();
            let mut external = 0;
            for &slot in &removed {
                let entry = self
                    .book
                    .slots
                    .get(&slot)
                    .expect("live descriptor membership");
                entry.generation.revoke_shared();
                if slot.0 != serial {
                    self.physical.get_mut(&slot.0).unwrap().advance(next);
                    external += 1;
                }
                self.retiring.remove(slot, &entry.value);
            }
            if !removed.is_empty() {
                self.virtual_slots.advance(next);
            }
            let book = Arc::make_mut(&mut self.book);
            book.physical.remove(&serial);
            book.virtual_slots = self.virtual_slots.stamp();
            let candidates = removed.len();
            for slot in removed {
                book.slots.remove(slot);
                if let Some(generation) = self.physical.get(&slot.0) {
                    book.physical.insert(slot.0, generation.stamp());
                }
            }
            eprintln!(
                "nvn.pool_retire_index kind=descriptors pool={serial} candidates={candidates} registered={registered} external={external}"
            );
            Ok(())
        }
    }
}
mod texture {
    //! A registered slot owns immutable view metadata across admitted book revisions.
    //! These cells retain successful construction; generation/scope grants use.
    use super::*;
    use std::sync::OnceLock;

    #[derive(Default)]
    pub(super) struct Views {
        sampled: OnceLock<Arc<PreparedTextureView>>,
        array: OnceLock<Option<Arc<PreparedTextureView>>>,
        storage: OnceLock<Arc<PreparedTextureView>>,
    }

    #[derive(Clone)]
    pub(in crate::graphics) struct DescriptorTexture(Arc<RegisteredSlot>);

    impl std::ops::Deref for DescriptorTexture {
        type Target = TextureBinding;

        fn deref(&self) -> &TextureBinding {
            let Registered::Texture(binding) = &self.0.value else {
                unreachable!("texture receipt names a registered texture");
            };
            binding
        }
    }

    impl DescriptorTexture {
        pub(super) fn from_slot(slot: &Arc<RegisteredSlot>) -> Option<Self> {
            matches!(&slot.value, Registered::Texture(_)).then(|| Self(slot.clone()))
        }

        pub(in crate::graphics) fn prepare_view(
            &self,
            usage: TextureUsage,
        ) -> Result<Arc<PreparedTextureView>, BootFault> {
            let cell = match usage {
                TextureUsage::Sampled => &self.0.views.sampled,
                TextureUsage::Storage => &self.0.views.storage,
                _ => return Ok(Arc::new(TextureBinding::prepare_view(self, usage)?)),
            };
            if let Some(view) = cell.get() {
                return Ok(view.clone());
            }
            // Pure format/subresource validation occurs at its original first use.
            // Failures are returned and never installed in the immutable cell.
            let view = Arc::new(TextureBinding::prepare_view(self, usage)?);
            Ok(cell.get_or_init(|| view).clone())
        }

        pub(in crate::graphics) fn sampled_array_view(
            &self,
        ) -> Result<Option<Arc<PreparedTextureView>>, BootFault> {
            let cell = &self.0.views.array;
            if let Some(view) = cell.get() {
                return Ok(view.clone());
            }
            let sampled = self.prepare_view(TextureUsage::Sampled)?;
            let view = if sampled.info().kind == nvn::abi::ImageViewType::TYPE_2D {
                sampled.sampled_array_view().map(Arc::new)
            } else {
                Some(sampled)
            };
            // None is a proven incompatible array shape, not a cached failure.
            Ok(cell.get_or_init(|| view).clone())
        }
    }
}
pub(in crate::graphics) use cache::{Cached, Scope};
pub(super) use cache::{Generation, Stamp as GenerationStamp};
pub(in crate::graphics) use pages::{TexturePage, TexturePageKey, TexturePageSource};
pub(in crate::graphics) use receipt::{DescriptorIdentity, DescriptorStamp, DescriptorWitness};
pub(in crate::graphics) use texture::DescriptorTexture;

type Slot = (u64, u64);

#[derive(Clone)]
pub(in crate::graphics) struct DescriptorPool(Arc<Directory>);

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

struct RegisteredSlot {
    value: Registered,
    generation: Generation,
    views: texture::Views,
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

pub(super) use book::Book;

pub(super) struct Descriptors {
    objects: BTreeMap<u64, DescriptorPool>,
    book: Arc<Book>,
    physical: BTreeMap<u64, Generation>,
    retiring: retirement::Index,
    virtual_slots: Generation,
    next_pool: u64,
}

impl Default for Descriptors {
    fn default() -> Self {
        let virtual_slots = Generation::default();
        Self {
            objects: BTreeMap::new(),
            book: Arc::new(Book::new(virtual_slots.stamp())),
            physical: BTreeMap::new(),
            retiring: Default::default(),
            virtual_slots,
            next_pool: 0,
        }
    }
}

impl Descriptors {
    pub(super) fn reader(&self) -> Arc<Book> {
        self.book.clone()
    }

    pub fn install_backing(&mut self, serial: u64) {
        let generation = Generation::default();
        Arc::make_mut(&mut self.book)
            .physical
            .insert(serial, generation.stamp());
        self.physical.insert(serial, generation);
    }

    fn register(&mut self, slot: Slot, value: Registered) -> Result<(), BootFault> {
        if self
            .book
            .slots
            .get(&slot)
            .is_some_and(|current| current.value.same_binding(&value))
        {
            return Ok(());
        }
        let next = add(self.virtual_slots.number(), 1)?;
        self.physical.get_mut(&slot.0).unwrap().advance(next);
        self.virtual_slots.advance(next);
        if let Some(entry) = self.book.slots.get(&slot) {
            entry.generation.revoke_shared();
            self.retiring.remove(slot, &entry.value);
        }
        self.retiring.insert(slot, &value);
        let mut generation = Generation::default();
        generation.advance(next);
        let book = Arc::make_mut(&mut self.book);
        book.physical.insert(slot.0, self.physical[&slot.0].stamp());
        book.virtual_slots = self.virtual_slots.stamp();
        book.slots.insert(
            slot,
            Arc::new(RegisteredSlot {
                value,
                generation,
                views: Default::default(),
            }),
        );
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

impl ReadOwners {
    pub(in crate::graphics) fn descriptor_witness(
        &self,
        pool: &DescriptorPool,
    ) -> DescriptorWitness {
        self.descriptor_stamp(pool).witness()
    }

    pub(in crate::graphics) fn descriptor_stamp(&self, pool: &DescriptorPool) -> DescriptorStamp {
        let backing = self.descriptors.physical.get(&pool.0.pool.serial);
        let virtual_slots = pool
            .0
            .pool
            .is_virtual()
            .then_some(&self.descriptors.virtual_slots);
        let virtual_map = pool.0.pool.is_virtual().then_some(&self.pools.mapping);
        DescriptorStamp::new(pool, [backing, virtual_slots, virtual_map])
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
    ) -> Result<Option<DescriptorTexture>, BootFault> {
        let slot = self.descriptor_slot(pool, slot)?;
        Ok(self
            .descriptors
            .slots
            .get(&slot)
            .and_then(DescriptorTexture::from_slot))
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
        Ok(
            match self.descriptors.slots.get(&slot).map(|entry| &entry.value) {
                Some(Registered::Sampler(sampler)) => Some(*sampler),
                _ => None,
            },
        )
    }

    fn registered_slots(
        &self,
        pool: &DescriptorPool,
    ) -> impl Iterator<Item = (u32, &Arc<RegisteredSlot>)> {
        let d = &pool.0;
        let start = d.pool.address + d.offset;
        self.pools
            .descriptor_spans(&d.pool, d.offset, u64::from(d.count) * 32)
            .into_iter()
            .flat_map(move |(address, serial, offset, size)| {
                self.descriptors.slots.range(serial, offset, size).map(
                    move |(&(_, slot), entry)| {
                        (((address - start + slot - offset) / 32) as u32, entry)
                    },
                )
            })
    }

    pub(in crate::graphics) fn sampler_descriptors(
        &self,
        pool: &DescriptorPool,
    ) -> Vec<(u32, Sampler)> {
        self.registered_slots(pool)
            .filter_map(|(i, v)| match &v.value {
                Registered::Sampler(t) => Some((i, *t)),
                _ => None,
            })
            .collect()
    }
}

impl Resources {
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
                let pool = self.pools.get(x[1])?;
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
