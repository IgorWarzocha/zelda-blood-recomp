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

    impl DescriptorsInner {
        pub(super) fn retire(
            &mut self,
            serial: u64,
        ) -> Result<Vec<Arc<RegisteredSlot>>, BootFault> {
            self.physical.remove(&serial);
            let next = add(self.next_generation, 1)?;
            self.next_generation = next;
            let registered = self.retiring.slots;
            let removed = self.retiring.dependents.remove(&serial).unwrap_or_default();
            let mut external = 0;
            let mut touched: BTreeMap<u64, (bool, bool, u16, [u64; book::SLOT_BUCKET_PAGES])> =
                BTreeMap::new();
            let mut retired_textures = false;
            let mut retired_samplers = false;
            let mut retired_classes = 0u16;
            let mut retired_buckets = [0u64; book::SLOT_BUCKET_PAGES];
            let mut dropped = Vec::with_capacity(removed.len());
            for &slot in &removed {
                let entry = self
                    .book
                    .slots
                    .get(&slot)
                    .expect("live descriptor membership");
                dropped.push(entry.clone());
                entry.generation.revoke_shared();
                let is_texture = matches!(entry.value, Registered::Texture(_));
                let is_sampler = matches!(entry.value, Registered::Sampler(_));
                let class_mask = texture_class::for_registered(&entry.value);
                let bucket = book::slot_bucket(slot.1);
                let bucket_page = bucket / book::SLOT_BUCKET_PAGE_SIZE;
                let bucket_bit = 1u64 << (bucket % book::SLOT_BUCKET_PAGE_SIZE);
                if slot.0 != serial {
                    let delta = touched.entry(slot.0).or_insert((
                        false,
                        false,
                        0,
                        [0; book::SLOT_BUCKET_PAGES],
                    ));
                    delta.0 |= is_texture;
                    delta.1 |= is_sampler;
                    delta.2 |= class_mask;
                    delta.3[bucket_page] |= bucket_bit;
                    external += 1;
                }
                retired_textures |= is_texture;
                retired_samplers |= is_sampler;
                retired_classes |= class_mask;
                retired_buckets[bucket_page] |= bucket_bit;
                self.retiring.remove(slot, &entry.value);
            }
            for (&phys_serial, &(tex, samp, classes, buckets)) in &touched {
                self.physical
                    .get_mut(&phys_serial)
                    .unwrap()
                    .advance_many(next, tex, samp, classes, &buckets);
            }
            if !removed.is_empty() {
                self.virtual_slots.advance_many(
                    next,
                    retired_textures,
                    retired_samplers,
                    retired_classes,
                    &retired_buckets,
                );
            }
            let book = Arc::make_mut(&mut self.book);
            book.physical.remove(&serial);
            if !removed.is_empty() {
                self.virtual_slots.refresh_stamp_many(
                    &mut book.virtual_slots,
                    retired_textures,
                    retired_samplers,
                    retired_classes,
                    &retired_buckets,
                );
            }
            let candidates = removed.len();
            for slot in removed {
                book.slots.remove(slot);
            }
            for (phys_serial, (tex, samp, classes, buckets)) in touched {
                if let (Some(backing), Some(stamp)) = (
                    self.physical.get(&phys_serial),
                    book.physical.get_mut(&phys_serial),
                ) {
                    backing.refresh_stamp_many(stamp, tex, samp, classes, &buckets);
                }
            }
            eprintln!(
                "nvn.pool_retire_index kind=descriptors pool={serial} candidates={candidates} registered={registered} external={external}"
            );
            Ok(dropped)
        }
    }
}
mod texture_class {
    //! Coarse texture-class partition kept side by side between producer
    //! registration and consumer wide-sampled selection so they cannot drift.
    use super::*;
    use nvn::abi as vk;
    use shader::native as n;

    const D1_COLOR: u16 = 1 << 0;
    const D1_ARRAY_COLOR: u16 = 1 << 1;
    const D2_COLOR: u16 = 1 << 2;
    const D2_DEPTH: u16 = 1 << 3;
    const D2_MS: u16 = 1 << 4;
    const D2_ARRAY_COLOR: u16 = 1 << 5;
    const D2_ARRAY_DEPTH: u16 = 1 << 6;
    const D3: u16 = 1 << 7;
    const CUBE_COLOR: u16 = 1 << 8;
    const CUBE_DEPTH: u16 = 1 << 9;
    const CUBE_ARRAY: u16 = 1 << 10;
    const OTHER: u16 = 1 << 11;
    const ALL: u16 = (1 << book::TEXTURE_CLASS_COUNT) - 1;

    pub(super) fn for_registered(value: &Registered) -> u16 {
        let Registered::Texture(binding) = value else {
            return 0;
        };
        if binding.descriptor_target() == 10 {
            return OTHER;
        }
        let Ok(info) = binding.view_info(TextureUsage::Sampled) else {
            // Preserve exact first-fault visibility if a malformed texture is registered.
            return ALL;
        };
        let depth = info.aspects.contains(vk::ImageAspectFlags::DEPTH);
        let ms = binding.desc.samples > 1;
        match (info.kind, depth, ms) {
            (vk::ImageViewType::TYPE_1D, false, false) => D1_COLOR,
            (vk::ImageViewType::TYPE_1D_ARRAY, false, false) => D1_ARRAY_COLOR,
            (vk::ImageViewType::TYPE_2D, false, false) => {
                D2_COLOR
                    | if info.layers.len() == 1 {
                        D2_ARRAY_COLOR
                    } else {
                        0
                    }
            }
            (vk::ImageViewType::TYPE_2D, true, false) => {
                D2_DEPTH
                    | if info.layers.len() == 1 {
                        D2_ARRAY_DEPTH
                    } else {
                        0
                    }
            }
            (vk::ImageViewType::TYPE_2D | vk::ImageViewType::TYPE_2D_ARRAY, _, true) => D2_MS,
            (vk::ImageViewType::TYPE_2D_ARRAY, false, false) => D2_ARRAY_COLOR,
            (vk::ImageViewType::TYPE_2D_ARRAY, true, false) => D2_ARRAY_DEPTH,
            (vk::ImageViewType::TYPE_3D, _, _) => D3,
            (vk::ImageViewType::CUBE, false, _) => CUBE_COLOR,
            (vk::ImageViewType::CUBE, true, _) => CUBE_DEPTH,
            (vk::ImageViewType::CUBE_ARRAY, _, _) => CUBE_ARRAY,
            _ => OTHER,
        }
    }

    /// Exact superset of texture classes accepted by `ImageClass::matches` and
    /// `ImageUse::accepts_binding` for read-only wide-sampled uses.
    pub(in crate::graphics) fn for_usage(usage: n::ImageUse) -> Option<u16> {
        if usage.kind != n::ImageKind::Sampled || usage.access != n::ACCESS_READ {
            return None;
        }
        let dim = usage.dimension_hint()?;
        if matches!(usage.opcode, 0xb66 | 0xf66 | 0x367) && dim == 0 {
            return Some(D1_COLOR | OTHER);
        }
        let filtered_op = matches!(
            usage.opcode,
            0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
        );
        let d2_only_op = matches!(usage.opcode, 0xb63 | 0xf63 | 0xb6c | 0xf6c);
        let non_array_op = matches!(usage.opcode, 0xb69 | 0xf69 | 0x36a);
        let depth_comp_op = matches!(usage.opcode, 0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63);
        Some(match dim {
            0 => {
                if d2_only_op {
                    0
                } else {
                    D1_COLOR | OTHER
                }
            }
            1 => {
                if filtered_op {
                    if depth_comp_op && usage.comparison {
                        D2_DEPTH
                    } else {
                        D2_COLOR | D2_DEPTH
                    }
                } else {
                    D2_COLOR | D2_DEPTH | D2_MS
                }
            }
            2 => {
                if d2_only_op {
                    0
                } else {
                    D3
                }
            }
            3 => {
                if d2_only_op {
                    0
                } else if depth_comp_op && usage.comparison {
                    CUBE_DEPTH
                } else {
                    CUBE_COLOR | CUBE_DEPTH
                }
            }
            4 => {
                if d2_only_op || non_array_op {
                    0
                } else {
                    D1_ARRAY_COLOR | OTHER
                }
            }
            5 => {
                if non_array_op {
                    0
                } else if filtered_op {
                    if depth_comp_op && usage.comparison {
                        D2_ARRAY_DEPTH
                    } else {
                        D2_ARRAY_COLOR | D2_ARRAY_DEPTH
                    }
                } else {
                    D2_ARRAY_COLOR | D2_ARRAY_DEPTH | D2_MS
                }
            }
            6 => {
                if filtered_op {
                    0
                } else {
                    OTHER
                }
            }
            7 => {
                if d2_only_op || non_array_op {
                    0
                } else {
                    CUBE_ARRAY
                }
            }
            _ => 0,
        })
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
    /// Sampled base, or the float sampler base. Array and storage slices follow.
    direct_base: u32,
    sideband: std::sync::atomic::AtomicU64,
}

fn direct_directory(
    pool: Arc<Pool>,
    identity: u64,
    offset: u64,
    count: u32,
    sampler: bool,
) -> Directory {
    let direct_base = if sampler {
        nvn::direct_heap::reserve_samplers(count)
    } else {
        nvn::direct_heap::reserve_images(count)
    };
    Directory {
        pool,
        identity,
        offset,
        count,
        sampler,
        direct_base,
        sideband: std::sync::atomic::AtomicU64::new(0),
    }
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
            (Self::Texture(a), Self::Texture(b)) => {
                a.same_descriptor(b) && a.direct_ids() == b.direct_ids()
            }
            _ => false,
        }
    }
}

pub(super) use book::Book;

pub(in crate::graphics) type DescriptorObjects =
    Arc<std::sync::RwLock<platform::fast_hash::FastHashMap<u64, DescriptorPool>>>;

pub(in crate::graphics) fn lookup_descriptor_pool(
    objects: &DescriptorObjects,
    address: u64,
    sampler: bool,
) -> Result<DescriptorPool, BootFault> {
    objects
        .read()
        .unwrap()
        .get(&address)
        .filter(|p| p.0.sampler == sampler && p.0.pool.is_live())
        .cloned()
        .ok_or_else(|| fault(("unknown NVN descriptor pool", address, sampler)))
}

struct DescriptorsInner {
    book: Arc<Book>,
    physical: BTreeMap<u64, book::Backing>,
    retiring: retirement::Index,
    virtual_slots: book::Backing,
    next_generation: u64,
}

impl Default for DescriptorsInner {
    fn default() -> Self {
        let virtual_slots = book::Backing::default();
        Self {
            book: Arc::new(Book::new(virtual_slots.stamp())),
            physical: BTreeMap::new(),
            retiring: Default::default(),
            virtual_slots,
            next_generation: 0,
        }
    }
}

impl DescriptorsInner {
    fn install_backing(&mut self, serial: u64) {
        let backing = book::Backing::default();
        Arc::make_mut(&mut self.book)
            .physical
            .insert(serial, backing.stamp());
        self.physical.insert(serial, backing);
    }

    fn register(
        &mut self,
        slot: Slot,
        value: Registered,
    ) -> Result<Option<Arc<RegisteredSlot>>, BootFault> {
        if let Some(current) = self.book.slots.get(&slot)
            && current.value.same_binding(&value)
        {
            if let (Registered::Texture(existing), Registered::Texture(incoming)) =
                (&current.value, &value)
                && incoming.is_storage()
            {
                existing.mark_storage();
            }
            return Ok(None);
        }
        let replaced = self.book.slots.get(&slot).cloned();
        let old_is_texture = replaced
            .as_ref()
            .is_some_and(|entry| matches!(entry.value, Registered::Texture(_)));
        let old_is_sampler = replaced
            .as_ref()
            .is_some_and(|entry| matches!(entry.value, Registered::Sampler(_)));
        let new_is_texture = matches!(value, Registered::Texture(_));
        let new_is_sampler = matches!(value, Registered::Sampler(_));
        let touch_textures = old_is_texture || new_is_texture;
        let touch_samplers = old_is_sampler || new_is_sampler;
        // Same-kind replacement (Texture->Texture or Sampler->Sampler) cannot affect
        // any SlotBucket witness, since live same-kind slots issue exact Slot witnesses.
        let bucket = (old_is_texture != new_is_texture || old_is_sampler != new_is_sampler)
            .then(|| book::slot_bucket(slot.1));
        let old_mask = replaced
            .as_ref()
            .map_or(0, |entry| texture_class::for_registered(&entry.value));
        let new_mask = texture_class::for_registered(&value);
        let class_mask = old_mask | new_mask;
        let next = add(self.next_generation, 1)?;
        self.next_generation = next;
        self.physical.get_mut(&slot.0).unwrap().advance(
            next,
            touch_textures,
            touch_samplers,
            class_mask,
            bucket,
        );
        self.virtual_slots
            .advance(next, touch_textures, touch_samplers, class_mask, bucket);
        if let Some(entry) = replaced.as_ref() {
            entry.generation.revoke_shared();
            self.retiring.remove(slot, &entry.value);
        }
        self.retiring.insert(slot, &value);
        let mut generation = Generation::default();
        generation.advance(next);
        let book = Arc::make_mut(&mut self.book);
        if let Some(stamp) = book.physical.get_mut(&slot.0) {
            self.physical[&slot.0].refresh_stamp(
                stamp,
                touch_textures,
                touch_samplers,
                class_mask,
                bucket,
            );
        } else {
            book.physical.insert(slot.0, self.physical[&slot.0].stamp());
        }
        self.virtual_slots.refresh_stamp(
            &mut book.virtual_slots,
            touch_textures,
            touch_samplers,
            class_mask,
            bucket,
        );
        book.slots.insert(
            slot,
            Arc::new(RegisteredSlot {
                value,
                generation,
                views: Default::default(),
            }),
        );
        Ok(replaced)
    }
}

/// Independent descriptor registry protected by its own Mutex, strictly ordered
/// beneath `metadata` and `owners.gpu` (`metadata -> owners.gpu -> descriptors`).
/// Never acquires any outer lock, so descriptor registration never blocks on `owners.gpu`.
#[derive(Clone)]
pub(in crate::graphics) struct Descriptors {
    pub(super) objects: DescriptorObjects,
    inner: Arc<std::sync::Mutex<DescriptorsInner>>,
    next_pool: Arc<std::sync::atomic::AtomicU64>,
}

impl Default for Descriptors {
    fn default() -> Self {
        Self {
            objects: Default::default(),
            inner: Arc::new(std::sync::Mutex::new(DescriptorsInner::default())),
            next_pool: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

impl Descriptors {
    fn poisoned() -> BootFault {
        BootFault::Poisoned {
            what: "NVN descriptors",
        }
    }

    fn with_inner<T>(
        &self,
        cpu: Option<&mut cpu::Cpu>,
        body: impl FnOnce(&mut DescriptorsInner) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        match self.inner.try_lock() {
            Ok(mut guard) => return body(&mut guard),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(Self::poisoned()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if let Some(cpu) = cpu {
            let workers = crate::active::with_rest(|rest| rest.workers.clone());
            workers.wait_host_once(cpu, || {
                let mut guard = self.inner.lock().map_err(|_| Self::poisoned())?;
                body(&mut guard)
            })
        } else {
            let mut guard = self.inner.lock().map_err(|_| Self::poisoned())?;
            body(&mut guard)
        }
    }

    pub(super) fn reader(&self) -> Result<Arc<Book>, BootFault> {
        self.with_inner(None, |inner| Ok(inner.book.clone()))
    }

    pub fn install_backing(&mut self, serial: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.install_backing(serial);
    }

    pub fn retire(&mut self, serial: u64) -> Result<(), BootFault> {
        let dropped = self.with_inner(None, |inner| inner.retire(serial))?;
        drop(dropped);
        Ok(())
    }

    fn register(
        &self,
        cpu: Option<&mut cpu::Cpu>,
        slot: Slot,
        value: Registered,
    ) -> Result<(), BootFault> {
        let replaced = self.with_inner(cpu, |inner| inner.register(slot, value))?;
        drop(replaced);
        Ok(())
    }

    fn next_pool_identity(&self) -> Result<u64, BootFault> {
        let prev = self
            .next_pool
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        add(prev, 1)
    }

    /// Fast path for `nvnTexturePool*` and `nvnSamplerPool*` without acquiring `owners.gpu`.
    /// Caller holds a short `metadata` read lease for stateful operations.
    /// Returns `Ok(false)` only when a virtual-pool registration needs `pools.pages` on `owners.gpu`.
    pub(in crate::graphics) fn try_invoke(
        &self,
        pools: &pool::PoolObjects,
        textures: &TextureObjects,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let (sampler, op) = if let Some(op) = name.strip_prefix("nvnSamplerPool") {
            (true, op)
        } else if let Some(op) = name.strip_prefix("nvnTexturePool") {
            (false, op)
        } else {
            return Err(unsupported(name, "descriptor operation"));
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
                let (pool, address) = pools.range(x[1], x[2], u64::from(count) * 32)?;
                if address % 32 != 0 {
                    call.cpu.x[0] = 0;
                    return Ok(true);
                }
                let mut object = [0; 24];
                put64(&mut object, 0, x[1]);
                put64(&mut object, 8, x[2]);
                put32(&mut object, 16, count);
                let identity = self.next_pool_identity()?;
                call.write(x[0], &object)?;
                let replaced = self.objects.write().unwrap().insert(
                    x[0],
                    DescriptorPool(Arc::new(direct_directory(pool, identity, x[2], count, sampler))),
                );
                drop(replaced);
                call.cpu.x[0] = 1;
            }
            "Finalize" => {
                call.write(x[0], &[0; 24])?;
                let removed = self.objects.write().unwrap().remove(&x[0]);
                drop(removed);
            }
            "RegisterTexture" | "RegisterImage" | "RegisterSampler" | "RegisterSamplerBuilder" => {
                let pool = lookup_descriptor_pool(&self.objects, x[0], sampler)?;
                let d = &pool.0;
                if !d.pool.is_live() {
                    return Err(fault(("retired NVN descriptor backing", d.identity)));
                }
                let index = x[1] as u32;
                if index >= d.count {
                    return Err(fault(("NVN descriptor index outside pool", index, d.count)));
                }
                if d.pool.is_virtual() {
                    return Ok(false);
                }
                let slot = (d.pool.serial, d.offset + 32 * u64::from(index));
                let entry = if sampler {
                    Registered::Sampler(super::super::guest_shaders::sampler_parameters(
                        call,
                        x[2],
                        op.ends_with("Builder"),
                    )?)
                } else {
                    let mut texture = textures.texture(x[2], x[3])?;
                    if op == "RegisterImage" {
                        texture.mark_storage();
                    }
                    texture.note_direct(d.direct_base, d.count, index);
                    Registered::Texture(texture)
                };
                self.register(Some(call.cpu), slot, entry)?;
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

impl DescriptorPool {
    pub fn identity(&self) -> u64 {
        self.0.identity
    }

    pub fn count(&self) -> u32 {
        self.0.count
    }

    pub fn direct_base(&self) -> u32 {
        self.0.direct_base
    }

    /// Device address of this pool's `tic_meta` or `tsc_policy` table.
    pub fn ensure_sideband(&self, device: &nvn::Preparation) -> Result<u64, BootFault> {
        use std::sync::atomic::Ordering;
        let existing = self.0.sideband.load(Ordering::Acquire);
        if existing != 0 {
            return Ok(existing);
        }
        let bytes = u64::from(self.0.count) * if self.0.sampler { 4 } else { 16 };
        let addr = device
            .direct_sideband(self.0.sampler, self.0.direct_base, bytes)
            .map_err(fault)?;
        match self.0.sideband.compare_exchange(
            0,
            addr,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(addr),
            Err(current) => Ok(current),
        }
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
        let sampler = pool.0.sampler;
        let virtual_pool = pool.0.pool.is_virtual();
        let backing = self.descriptors.physical.get(&pool.0.pool.serial).map(|b| {
            if virtual_pool {
                &b.retired
            } else {
                b.all_stamp(sampler)
            }
        });
        let virtual_slots =
            virtual_pool.then_some(self.descriptors.virtual_slots.all_stamp(sampler));
        let virtual_map = virtual_pool.then_some(&self.pools.mapping);
        DescriptorStamp::new(pool, [backing, virtual_slots, virtual_map])
    }

    pub(in crate::graphics) fn descriptor_usage_class_mask(
        usage: shader::native::ImageUse,
    ) -> Option<u16> {
        texture_class::for_usage(usage)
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
        lookup_descriptor_pool(&self.descriptors.objects, address, sampler)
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
                let identity = self.descriptors.next_pool_identity()?;
                call.write(x[0], &object)?;
                let replaced = self.descriptors.objects.write().unwrap().insert(
                    x[0],
                    DescriptorPool(Arc::new(direct_directory(pool, identity, x[2], count, sampler))),
                );
                drop(replaced);
                call.cpu.x[0] = 1;
            }
            "Finalize" => {
                call.write(x[0], &[0; 24])?;
                let removed = self.descriptors.objects.write().unwrap().remove(&x[0]);
                drop(removed);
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
                    let mut texture = self.texture(x[2], x[3])?;
                    if op == "RegisterImage" {
                        texture.mark_storage();
                    }
                    texture.note_direct(pool.direct_base(), pool.count(), x[1] as u32);
                    Registered::Texture(texture)
                };
                self.descriptors.register(None, slot, entry)?;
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
