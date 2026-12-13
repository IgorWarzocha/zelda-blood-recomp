//! Eager direct-heap descriptor registration for guest texture and sampler pools.
use super::{aliases::DirectSurfaceRegistration, pool::Pool, *};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
mod book;
pub(super) use book::Book;

mod retirement {
    use super::*;

    #[derive(Default)]
    pub(super) struct Index {
        dependents: BTreeMap<u64, BTreeSet<Slot>>,
        slots: usize,
    }

    impl Index {
        pub(super) fn external(slot: Slot, value: &Registered) -> Option<u64> {
            match value {
                Registered::Texture { binding, .. } => Some(binding.backing_serial()),
                Registered::Sampler { .. } => None,
            }
            .filter(|&serial| serial != slot.0)
        }

        fn unlink(&mut self, serial: u64, slot: Slot) {
            if let Some(slots) = self.dependents.get_mut(&serial) {
                slots.remove(&slot);
                if slots.is_empty() {
                    self.dependents.remove(&serial);
                }
            }
        }

        pub(super) fn install(&mut self, slot: Slot, old: Option<&Registered>, next: Option<u64>) {
            // The descriptor backing is a property of the slot, not the
            // occupant. Only a change of texture pool changes its other edge.
            if old.is_none() {
                self.dependents.entry(slot.0).or_default().insert(slot);
                self.slots += 1;
            }
            let previous = old.and_then(|v| Self::external(slot, v));
            if previous != next {
                if let Some(serial) = previous {
                    self.unlink(serial, slot);
                }
                if let Some(serial) = next {
                    self.dependents.entry(serial).or_default().insert(slot);
                }
            }
        }

        pub(super) fn remove(&mut self, slot: Slot, value: &Registered) {
            self.unlink(slot.0, slot);
            if let Some(serial) = Self::external(slot, value) {
                self.unlink(serial, slot);
            }
            self.slots -= 1;
        }
    }

    impl DescriptorsInner {
        pub(super) fn retire(
            &mut self,
            serial: u64,
        ) -> Result<(Vec<Arc<RegisteredSlot>>, bool), BootFault> {
            let registered = self.retiring.slots;
            let removed = self.retiring.dependents.remove(&serial).unwrap_or_default();
            let mut external = 0;
            let mut dropped = Vec::with_capacity(removed.len());
            let mut touched_storage = false;
            for &slot in &removed {
                let entry = self
                    .book
                    .slots
                    .get(&slot)
                    .expect("live descriptor membership");
                dropped.push(entry.clone());
                if let Some(manager_slot) = entry.manager_slot
                    && self.managed.get(&manager_slot) == Some(&slot)
                {
                    self.managed.remove(&manager_slot);
                }
                if slot.0 != serial {
                    external += 1;
                }
                if let Registered::Texture { binding, .. } = &entry.value
                    && binding.is_storage()
                {
                    touched_storage = true;
                }
                self.retiring.remove(slot, &entry.value);
            }
            let candidates = removed.len();
            let book = Arc::make_mut(&mut self.book);
            for slot in removed {
                book.slots.remove(slot);
            }
            eprintln!(
                "nvn.pool_retire_index kind=descriptors pool={serial} candidates={candidates} registered={registered} external={external}"
            );
            Ok((dropped, touched_storage))
        }
    }
}

mod texture {
    //! A registered texture slot owns its prepared sampled/storage view cells.
    use super::*;

    #[derive(Default)]
    pub(super) struct Views {
        pub(super) sampled: OnceLock<Arc<PreparedTextureView>>,
        pub(super) storage: OnceLock<Arc<PreparedTextureView>>,
    }

    #[derive(Clone)]
    pub(in crate::graphics) struct DescriptorTexture(Arc<RegisteredSlot>);

    impl std::ops::Deref for DescriptorTexture {
        type Target = TextureBinding;

        fn deref(&self) -> &TextureBinding {
            let Registered::Texture { binding, .. } = &self.0.value else {
                unreachable!("texture handle names a registered texture");
            };
            binding
        }
    }

    impl DescriptorTexture {
        pub(super) fn from_slot(slot: &Arc<RegisteredSlot>) -> Option<Self> {
            matches!(&slot.value, Registered::Texture { .. }).then(|| Self(slot.clone()))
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
            let view = Arc::new(TextureBinding::prepare_view(self, usage)?);
            Ok(cell.get_or_init(|| view).clone())
        }
    }
}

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
    sideband: AtomicU64,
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
        sideband: AtomicU64::new(0),
    }
}

type SamplerParams = [u8; 44];

enum Registered {
    Texture {
        binding: TextureBinding,
        _direct: Option<DirectSurfaceRegistration>,
    },
    Sampler {
        params: SamplerParams,
        _float: Option<nvn::Sampler>,
        _int: Option<nvn::Sampler>,
    },
}

struct RegisteredSlot {
    manager_slot: Option<u64>,
    value: Registered,
    views: texture::Views,
    /// `(pool_serial, direct_base, count, index, is_sampler)` for null-clearing external retirees.
    direct_slot: Option<(u64, u32, u32, u32, bool)>,
}

impl Registered {
    fn same_texture(&self, incoming: &TextureBinding) -> bool {
        matches!(
            self,
            Self::Texture { binding, .. }
                if binding.same_descriptor(incoming) && binding.direct_ids() == incoming.direct_ids()
        )
    }

    fn same_sampler(&self, incoming: &SamplerParams) -> bool {
        matches!(self, Self::Sampler { params, .. } if params == incoming)
    }
}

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

#[derive(Default)]
struct DescriptorsInner {
    book: Arc<Book>,
    retiring: retirement::Index,
    managed: platform::fast_hash::FastHashMap<u64, Slot>,
}

impl DescriptorsInner {
    fn same_sampler(&self, slot: Slot, params: &SamplerParams) -> bool {
        self.book
            .slots
            .get(&slot)
            .is_some_and(|entry| entry.value.same_sampler(params))
    }

    fn same_texture(
        &self,
        slot: Slot,
        incoming: &TextureBinding,
        is_image: bool,
        manager_slot: Option<u64>,
    ) -> bool {
        let Some(entry) = self.book.slots.get(&slot) else {
            return false;
        };
        if entry.manager_slot != manager_slot || !entry.value.same_texture(incoming) {
            return false;
        }
        if is_image {
            entry.views.storage.get().is_some()
        } else {
            entry.views.sampled.get().is_some() || incoming.descriptor_target() == 10
        }
    }

    fn install_slot(
        &mut self,
        slot: Slot,
        entry: Arc<RegisteredSlot>,
    ) -> Option<Arc<RegisteredSlot>> {
        let next = retirement::Index::external(slot, &entry.value);
        let manager_slot = entry.manager_slot;
        let replaced = Arc::make_mut(&mut self.book).slots.insert(slot, entry);
        if let Some(old) = replaced.as_ref().and_then(|v| v.manager_slot)
            && self.managed.get(&old) == Some(&slot)
        {
            self.managed.remove(&old);
        }
        if let Some(address) = manager_slot {
            self.managed.insert(address, slot);
        }
        self.retiring
            .install(slot, replaced.as_ref().map(|entry| &entry.value), next);
        replaced
    }
}

/// Independent descriptor registry protected by its own Mutex, strictly ordered
/// beneath `metadata` and `owners.gpu` (`metadata -> owners.gpu -> descriptors`).
/// Eagerly realizes and publishes descriptors into the global direct heap off `owners.gpu`.
#[derive(Clone, Default)]
pub(in crate::graphics) struct Descriptors {
    known_manager: Arc<OnceLock<bool>>,
    pub(super) objects: DescriptorObjects,
    inner: Arc<std::sync::Mutex<DescriptorsInner>>,
    next_pool: Arc<AtomicU64>,
    storage_generation: Arc<AtomicU64>,
    preparation: Arc<OnceLock<nvn::Preparation>>,
}

impl Descriptors {
    fn poisoned() -> BootFault {
        BootFault::Poisoned {
            what: "NVN descriptors",
        }
    }

    pub(in crate::graphics) fn attach_preparation(&self, prep: nvn::Preparation) {
        let _ = self.preparation.set(prep);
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

    pub(super) fn reader(&self) -> Result<(Arc<Book>, u64), BootFault> {
        let generation = self.storage_generation.load(Ordering::Acquire);
        let book = self.with_inner(None, |inner| Ok(inner.book.clone()))?;
        Ok((book, generation))
    }

    pub fn install_backing(&mut self, _serial: u64) {}

    // The dumped main's inlined RegisterTexture callers keep a pointer to
    // the owning 40-byte TIC entry across the SDK call. These are return
    // addresses, not call PCs. Other images use ordinary pool retirement.
    fn manager_slot(&self, cpu: &cpu::Cpu) -> Option<u64> {
        let address = match cpu.x[30] {
            0x70_0004_4b7c => cpu.x[23],
            0x70_0004_38c0 | 0x70_0004_501c => cpu.x[27],
            0x70_0004_6780 => cpu.x[19],
            _ => return None,
        };
        const MAIN: &str = "ca344998b12a1b9c98444162dde46f9f6a53326e6107434bc42dfae2bc4a5eb4";
        let known = self.known_manager.get_or_init(|| {
            crate::active::with_rest(|rest| {
                rest.native
                    .expected_hashes()
                    .iter()
                    .any(|h| h.name == "main" && h.sha256 == MAIN)
            })
        });
        known.then_some(address)
    }

    // main+5374bc decrements the wrapper's final reference while draining
    // the deferred TIC list. Only this manager's matching registration ends;
    // ordinary TextureFinalize does not invalidate a hardware descriptor.
    pub(super) fn release_managed(&self, cpu: &cpu::Cpu, serial: u64) -> Result<(), BootFault> {
        if cpu.x[30] != 0x70_0053_74d4 || self.known_manager.get() != Some(&true) {
            return Ok(());
        }
        // Only the frame flip at main+537388 drains after the bucket fence.
        // Ring exhaustion also invokes this recycler, without that wait.
        // Its prologue saves LR at fp+8. If unavailable, keep the slot.
        let Some(saved_lr) = cpu.x[29].checked_add(8) else {
            return Ok(());
        };
        let mut word = [0; 8];
        if !crate::active::with_rest(|rest| rest.fast_regions.try_fast_read(saved_lr, &mut word))
            || u64::from_le_bytes(word) != 0x70_0053_738c
        {
            return Ok(());
        }
        let address = cpu.x[26];
        let removed = self.with_inner(None, |inner| {
            let Some(&slot) = inner.managed.get(&address) else {
                return Ok(None);
            };
            let Some(entry) = inner.book.slots.get(&slot) else {
                return Ok(None);
            };
            if entry.manager_slot != Some(address)
                || !matches!(&entry.value, Registered::Texture { binding, .. }
                    if binding.texture_serial() == serial && !binding.is_storage())
            {
                return Ok(None);
            }
            let held = entry.clone();
            inner.managed.remove(&address);
            inner.retiring.remove(slot, &held.value);
            Arc::make_mut(&mut inner.book).slots.remove(slot);
            Ok(Some(held))
        })?;
        // No direct heap write. Old books keep their slots, and the alias
        // registry still requires a later overwrite and GPU retirement.
        drop(removed);
        Ok(())
    }

    pub fn retire(&mut self, serial: u64) -> Result<(), BootFault> {
        let (dropped, touched_storage) = self.with_inner(None, |inner| inner.retire(serial))?;
        if touched_storage {
            self.storage_generation.fetch_add(1, Ordering::Release);
        }
        if let Some(prep) = self.preparation.get() {
            let zero_meta = [0u8; 16];
            for entry in &dropped {
                let Some((pool_serial, base, count, index, is_sampler)) = entry.direct_slot else {
                    continue;
                };
                if pool_serial == serial || index >= count {
                    continue;
                }
                if is_sampler {
                    let _ = prep.clear_direct_sampler(base + index * 2);
                    let _ = prep.clear_direct_sampler(base + index * 2 + 1);
                    let _ = prep.direct_sideband_write(true, base, u64::from(index) * 4, &[0u8; 4]);
                } else {
                    let _ = prep.clear_direct_image(base + index);
                    let _ = prep.clear_direct_image(base + count + index);
                    let _ = prep.clear_direct_image(base + 2 * count + index);
                    let _ =
                        prep.direct_sideband_write(false, base, u64::from(index) * 16, &zero_meta);
                }
            }
        }
        drop(dropped);
        Ok(())
    }

    fn next_pool_identity(&self) -> Result<u64, BootFault> {
        let prev = self.next_pool.fetch_add(1, Ordering::Relaxed);
        add(prev, 1)
    }

    fn register_sampler_slot(
        &self,
        cpu: Option<&mut cpu::Cpu>,
        pool: &DescriptorPool,
        slot: Slot,
        index: u32,
        params: SamplerParams,
    ) -> Result<(), BootFault> {
        let d = &pool.0;
        let unchanged = self.with_inner(cpu, |inner| Ok(inner.same_sampler(slot, &params)))?;
        if unchanged {
            return Ok(());
        }
        let (float_sampler, int_sampler) = if let Some(prep) = self.preparation.get() {
            let (info_f, opt_f) = super::super::guest_shaders::sampler_native(&params, false)?;
            let sf = prep.sampler_with_options(&info_f, opt_f).map_err(fault)?;
            let (info_i, opt_i) = super::super::guest_shaders::sampler_native(&params, true)?;
            let si = prep.sampler_with_options(&info_i, opt_i).map_err(fault)?;
            let base = d.direct_base;
            prep.place_direct_sampler(base + index * 2, &sf)
                .map_err(fault)?;
            prep.place_direct_sampler(base + index * 2 + 1, &si)
                .map_err(fault)?;
            pool.ensure_sideband(prep)?;
            let word =
                shader::native::SamplerBinding::encode_policy([params[2], params[3], params[4]]);
            prep.direct_sideband_write(true, base, u64::from(index) * 4, &word.to_le_bytes())
                .map_err(fault)?;
            (Some(sf), Some(si))
        } else {
            (None, None)
        };
        let entry = Arc::new(RegisteredSlot {
            manager_slot: None,
            value: Registered::Sampler {
                params,
                _float: float_sampler,
                _int: int_sampler,
            },
            views: Default::default(),
            direct_slot: Some((d.pool.serial, d.direct_base, d.count, index, true)),
        });
        let replaced = self.with_inner(None, |inner| Ok(inner.install_slot(slot, entry)))?;
        drop(replaced);
        Ok(())
    }

    fn register_texture_slot(
        &self,
        cpu: Option<&mut cpu::Cpu>,
        pool: &DescriptorPool,
        slot: Slot,
        index: u32,
        mut texture: TextureBinding,
        is_image: bool,
    ) -> Result<(), BootFault> {
        let d = &pool.0;
        // Track actual registrations separately from the builder's usage flags.
        if is_image {
            texture.mark_storage();
        }
        texture.note_direct(d.direct_base, d.count, index);
        let manager_slot = if !is_image && texture.virtual_backing() {
            cpu.as_deref().and_then(|cpu| self.manager_slot(cpu))
        } else {
            None
        };
        let unchanged = self.with_inner(cpu, |inner| {
            Ok(inner.same_texture(slot, &texture, is_image, manager_slot))
        })?;
        if unchanged {
            return Ok(());
        }
        let views = texture::Views::default();
        let mut direct_reg = None;
        if texture.descriptor_target() != 10
            && let Some(prep) = self.preparation.get()
        {
            let usage = if is_image {
                TextureUsage::Storage
            } else {
                TextureUsage::Sampled
            };
            if let Ok(prepared) = texture.prepare_view(usage) {
                let prepared = Arc::new(prepared);
                let view = prepared.realize_prepared(prep)?;
                if is_image {
                    let _ = views.storage.set(prepared);
                } else {
                    direct_reg = Some(
                        texture
                            .aliases()
                            .register_direct_surface(view.surface(), &prepared.regions())?,
                    );
                    let _ = views.sampled.set(prepared);
                }
            }
        }
        if is_image {
            self.storage_generation.fetch_add(1, Ordering::Release);
        }
        let entry = Arc::new(RegisteredSlot {
            manager_slot,
            value: Registered::Texture {
                binding: texture,
                _direct: direct_reg,
            },
            views,
            direct_slot: Some((d.pool.serial, d.direct_base, d.count, index, false)),
        });
        let replaced = self.with_inner(None, |inner| Ok(inner.install_slot(slot, entry)))?;
        drop(replaced);
        Ok(())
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
                let desc_pool = DescriptorPool(Arc::new(direct_directory(
                    pool, identity, x[2], count, sampler,
                )));
                if let Some(prep) = self.preparation.get() {
                    let _ = desc_pool.ensure_sideband(prep)?;
                }
                call.write(x[0], &object)?;
                let replaced = self.objects.write().unwrap().insert(x[0], desc_pool);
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
                if sampler {
                    let params = super::super::guest_shaders::sampler_parameters(
                        call,
                        x[2],
                        op.ends_with("Builder"),
                    )?;
                    self.register_sampler_slot(Some(call.cpu), &pool, slot, index, params)?;
                } else {
                    let texture = textures.texture(x[2], x[3])?;
                    self.register_texture_slot(
                        Some(call.cpu),
                        &pool,
                        slot,
                        index,
                        texture,
                        op == "RegisterImage",
                    )?;
                }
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
    pub fn count(&self) -> u32 {
        self.0.count
    }

    pub fn direct_base(&self) -> u32 {
        self.0.direct_base
    }

    /// Device address of this pool's `tic_meta` or `tsc_policy` table.
    pub fn ensure_sideband(&self, device: &nvn::Preparation) -> Result<u64, BootFault> {
        let existing = self.0.sideband.load(Ordering::Acquire);
        if existing != 0 {
            return Ok(existing);
        }
        let bytes = u64::from(self.0.count) * if self.0.sampler { 4 } else { 16 };
        let addr = device
            .direct_sideband(self.0.sampler, self.0.direct_base, bytes)
            .map_err(fault)?;
        match self
            .0
            .sideband
            .compare_exchange(0, addr, Ordering::Release, Ordering::Acquire)
        {
            Ok(_) => Ok(addr),
            Err(current) => Ok(current),
        }
    }
}

impl ReadOwners {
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
        device: &nvn::Device,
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
        self.descriptors.attach_preparation(device.preparation());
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
                let desc_pool = DescriptorPool(Arc::new(direct_directory(
                    pool, identity, x[2], count, sampler,
                )));
                let _ = desc_pool.ensure_sideband(&device.preparation())?;
                call.write(x[0], &object)?;
                let replaced = self
                    .descriptors
                    .objects
                    .write()
                    .unwrap()
                    .insert(x[0], desc_pool);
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
                let index = x[1] as u32;
                let slot = self.descriptor_slot(&pool, index)?;
                if sampler {
                    let params = super::super::guest_shaders::sampler_parameters(
                        call,
                        x[2],
                        op.ends_with("Builder"),
                    )?;
                    self.descriptors
                        .register_sampler_slot(None, &pool, slot, index, params)?;
                } else {
                    let texture = self.texture(x[2], x[3])?;
                    self.descriptors.register_texture_slot(
                        None,
                        &pool,
                        slot,
                        index,
                        texture,
                        op == "RegisterImage",
                    )?;
                }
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
