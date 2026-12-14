//! 1-level flat GPU page table translating 40-bit guest GPU VAs to 4 KiB-aligned host BDAs.
//!
//! Geometry: `[0 .. 0x90_0000_0000)` (576 GiB = `150,994,944` 4 KiB pages)
//! - Flat PTE array: `(page_count + 1) * 8 B` (~1.125 GiB) sparse `VkBuffer`
//!   (`va >> 12`, clamped to sentinel slot `page_count` on OOB).
//! - Unmapped slabs alias a single all-zero 64 KiB coherent `VkDeviceMemory`
//!   slab so every GPU read hits real backed memory (zero null-PRT faults, safe
//!   against GFX12 `has_smem_with_null_prt_bug`).
//! - Active 64 KiB slabs (8,192 PTEs = 32 MiB guest VA each) are suballocated
//!   from 4 MiB coherent ReBAR chunks and bound lazily via `vkQueueBindSparse`.
//! - Small private tables (`new_tiny`, e.g. `SceneCompaction`) use a dense
//!   `Buffer::page_table` with the identical 1-level shader ABI.
//! - Shadow copies live in cached host RAM so `map`, `unmap`, and
//!   `translate_host*` never read from Write-Combining ReBAR memory.
use crate::{
    Error, PhysicalReadRole, PhysicalSlice, PhysicalUse,
    allocation::{Buffer, Span},
    context::Context,
    timeline::Timeline,
};
use ash::vk;
use platform::fast_hash::FastHashMap;
use std::{
    ptr::NonNull,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering, fence},
    },
};

pub const PTE_VALID: u64 = 0x1;
pub const PTE_LARGE_16M: u64 = 0x2;
pub const PTE_READ: u64 = 0x4;
pub const PTE_WRITE: u64 = 0x8;
pub const PAGE_SIZE: u64 = 4096;
pub const LARGE_PAGE_SIZE: u64 = 16 << 20;
pub const L1_ENTRIES: u32 = 36_864;
pub const L2_ENTRIES: usize = 4_096;
pub const PAGE_COUNT: u32 = L1_ENTRIES * (L2_ENTRIES as u32);
const PTE_ADDR_MASK: u64 = !0xFFF;
const PTE_PERM_MASK: u64 = PTE_READ | PTE_WRITE;
const SLABS_PER_CHUNK: usize = 64;

pub struct PageTable {
    ctx: Arc<Context>,
    address: u64,
    page_count: u32,
    state: RwLock<Backend>,
}

enum Backend {
    Sparse(SparseBackend),
    Dense(DenseBackend),
}

struct DenseBackend {
    buffer: Arc<Buffer>,
    ptr: NonNull<AtomicU64>,
    shadow: Box<[u64]>,
}

struct SparseBackend {
    buffer: vk::Buffer,
    zero_memory: vk::DeviceMemory,
    zero_ptr: NonNull<u8>,
    readers: Arc<Timeline>,
    last_bind_value: u64,
    slab_bytes: u64,
    slab_entries: usize,
    memory_type_index: u32,
    chunks: Vec<SlabChunk>,
    next_chunk_slab: usize,
    slabs: FastHashMap<usize, SparseSlab>,
}

struct SlabChunk {
    memory: vk::DeviceMemory,
    base_ptr: NonNull<u8>,
}

struct SparseSlab {
    ptr: NonNull<AtomicU64>,
    shadow: Box<[u64]>,
}

// SAFETY: `DenseBackend::ptr`, `SlabChunk::base_ptr`, and `SparseSlab::ptr`
// point into persistently mapped coherent device memory kept alive by their
// owning `Buffer` / `Vec<SlabChunk>` until `Drop`; mutations are serialized by
// `PageTable::state: RwLock<Backend>`.
unsafe impl Send for PageTable {}
unsafe impl Sync for PageTable {}

#[inline]
fn flush_wc_writes() {
    fence(Ordering::Release);
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
}

fn pick_coherent_memory_type(
    heaps: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
) -> Option<u32> {
    let coherent = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    let preferred = coherent | vk::MemoryPropertyFlags::DEVICE_LOCAL;
    for want in [preferred, coherent] {
        for i in 0..heaps.memory_type_count {
            if (type_bits & (1u32 << i)) != 0
                && heaps.memory_types[i as usize].property_flags.contains(want)
            {
                return Some(i);
            }
        }
    }
    None
}

fn alloc_mapped_device_memory(
    ctx: &Context,
    bytes: u64,
    memory_type_index: u32,
) -> Result<(vk::DeviceMemory, NonNull<u8>), Error> {
    let mut flags =
        vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(bytes)
        .memory_type_index(memory_type_index)
        .push_next(&mut flags);
    let memory = unsafe { ctx.vk.allocate_memory(&info, None) }?;
    let mapped = match unsafe {
        ctx.vk
            .map_memory(memory, 0, bytes, vk::MemoryMapFlags::empty())
    } {
        Ok(ptr) => ptr as *mut u8,
        Err(err) => {
            unsafe { ctx.vk.free_memory(memory, None) };
            return Err(err.into());
        }
    };
    let Some(ptr) = NonNull::new(mapped) else {
        unsafe {
            ctx.vk.unmap_memory(memory);
            ctx.vk.free_memory(memory, None);
        }
        return Err(Error::Invalid("null mapped memory for sparse page table"));
    };
    unsafe {
        std::ptr::write_bytes(ptr.as_ptr(), 0, bytes as usize);
    }
    Ok((memory, ptr))
}

impl SparseBackend {
    fn submit_binds(
        &mut self,
        ctx: &Context,
        binds: &[vk::SparseMemoryBind],
        submitted: u64,
    ) -> Result<(), Error> {
        // Only first promotion changes the binding. A previous shader may
        // still be looking up an unmapped address in the zero slab. Retain
        // its timeline through the last bind, even during device teardown.
        let prior_reader =
            (submitted > self.readers.observed()).then_some((self.readers.semaphore, submitted));
        self.last_bind_value =
            ctx.sparse_bind
                .submit_buffer_binds(ctx, self.buffer, binds, prior_reader)?;
        Ok(())
    }

    fn alloc_slab(
        &mut self,
        ctx: &Context,
    ) -> Result<(vk::DeviceMemory, u64, NonNull<AtomicU64>), Error> {
        if self.chunks.is_empty() || self.next_chunk_slab >= SLABS_PER_CHUNK {
            let chunk_bytes = self.slab_bytes * (SLABS_PER_CHUNK as u64);
            let (memory, base_ptr) =
                alloc_mapped_device_memory(ctx, chunk_bytes, self.memory_type_index)?;
            self.chunks.push(SlabChunk { memory, base_ptr });
            self.next_chunk_slab = 0;
        }
        let slot = self.next_chunk_slab;
        self.next_chunk_slab += 1;
        let chunk = self.chunks.last().unwrap();
        let offset = (slot as u64) * self.slab_bytes;
        let raw = unsafe { chunk.base_ptr.as_ptr().add(offset as usize) };
        assert_eq!(
            (raw as usize) % std::mem::align_of::<AtomicU64>(),
            0,
            "sparse page table slab must be 8-byte aligned"
        );
        let ptr = NonNull::new(raw as *mut AtomicU64).unwrap();
        Ok((chunk.memory, offset, ptr))
    }

    fn destroy(&mut self, ctx: &Context) {
        ctx.sparse_bind.wait(ctx, self.last_bind_value);
        unsafe {
            ctx.vk.destroy_buffer(self.buffer, None);
            ctx.vk.unmap_memory(self.zero_memory);
            ctx.vk.free_memory(self.zero_memory, None);
            for chunk in self.chunks.drain(..) {
                ctx.vk.unmap_memory(chunk.memory);
                ctx.vk.free_memory(chunk.memory, None);
            }
        }
        let _ = self.zero_ptr;
    }
}

impl Drop for PageTable {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.write()
            && let Backend::Sparse(sparse) = &mut *guard
        {
            sparse.destroy(&self.ctx);
        }
    }
}

impl PageTable {
    pub(crate) fn new(ctx: &Arc<Context>, readers: Arc<Timeline>) -> Result<Arc<Self>, Error> {
        let caps = &ctx.caps;
        let supports_sparse = caps.core.sparse_binding != 0
            && caps.core.sparse_residency_buffer != 0
            && caps.core.sparse_residency_aliased != 0;
        let queue_sparse = unsafe {
            ctx.renderer
                .instance()
                .get_physical_device_queue_family_properties(ctx.renderer.physical)
        }
        .get(ctx.family as usize)
        .is_some_and(|p| p.queue_flags.contains(vk::QueueFlags::SPARSE_BINDING));
        if !supports_sparse || !queue_sparse {
            return Err(Error::NoDevice(
                "1-level sparse flat page table requires sparseBinding + sparseResidencyBuffer + sparseResidencyAliased",
            ));
        }

        // Allocate `(PAGE_COUNT + 1) * 8` rounded up to sparse alignment so
        // OOB clamping onto slot `PAGE_COUNT` always reads a backed zero PTE.
        let min_bytes = (u64::from(PAGE_COUNT) + 1) * 8;
        let create_info = vk::BufferCreateInfo::default()
            .flags(
                vk::BufferCreateFlags::SPARSE_BINDING
                    | vk::BufferCreateFlags::SPARSE_RESIDENCY
                    | vk::BufferCreateFlags::SPARSE_ALIASED,
            )
            .size(min_bytes)
            .usage(
                vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            )
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let probe = unsafe { ctx.vk.create_buffer(&create_info, None) }?;
        let reqs = unsafe { ctx.vk.get_buffer_memory_requirements(probe) };
        unsafe { ctx.vk.destroy_buffer(probe, None) };

        let slab_bytes = reqs.alignment.max(65_536);
        debug_assert!(slab_bytes.is_power_of_two() && slab_bytes.is_multiple_of(8));
        let total_bytes = min_bytes.div_ceil(slab_bytes) * slab_bytes;
        let slab_count = (total_bytes / slab_bytes) as usize;
        let slab_entries = (slab_bytes / 8) as usize;

        let memory_type_index =
            pick_coherent_memory_type(&ctx.renderer.heaps, reqs.memory_type_bits).ok_or(
                Error::NoDevice("no coherent host memory type for sparse flat page table"),
            )?;

        let buffer_info = create_info.size(total_bytes);
        let buffer = unsafe { ctx.vk.create_buffer(&buffer_info, None) }?;
        let (zero_memory, zero_ptr) =
            match alloc_mapped_device_memory(ctx, slab_bytes, memory_type_index) {
                Ok(pair) => pair,
                Err(err) => {
                    unsafe { ctx.vk.destroy_buffer(buffer, None) };
                    return Err(err);
                }
            };
        flush_wc_writes();

        let mut sparse = SparseBackend {
            buffer,
            zero_memory,
            zero_ptr,
            readers,
            last_bind_value: 0,
            slab_bytes,
            slab_entries,
            memory_type_index,
            chunks: Vec::new(),
            next_chunk_slab: 0,
            slabs: FastHashMap::default(),
        };

        // Bind every slab of the 1.125 GiB flat table to the single 64 KiB
        // zero slab once at startup (zero null-PRT reads on GFX12).
        let binds: Vec<vk::SparseMemoryBind> = (0..slab_count)
            .map(|i| {
                vk::SparseMemoryBind::default()
                    .resource_offset((i as u64) * slab_bytes)
                    .size(slab_bytes)
                    .memory(zero_memory)
                    .memory_offset(0)
            })
            .collect();
        if let Err(err) = sparse.submit_binds(ctx, &binds, 0) {
            sparse.destroy(ctx);
            return Err(err);
        }

        let address = unsafe {
            ctx.vk
                .get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer))
        };
        assert_eq!(
            address & 0xFFF,
            0,
            "sparse flat page table BDA must be 4 KiB aligned: {address:#x}"
        );
        eprintln!(
            "nvn: 1-level sparse flat page table ready pages={PAGE_COUNT} bytes={} slabs={slab_count} slab_bytes={slab_bytes} bda={address:#x}",
            total_bytes
        );
        Ok(Arc::new(Self {
            ctx: ctx.clone(),
            address,
            page_count: PAGE_COUNT,
            state: RwLock::new(Backend::Sparse(sparse)),
        }))
    }

    /// Create a tiny private 1-level dense page table (e.g. for `SceneCompaction`)
    /// covering `l1_entries` 16 MiB regions, populated with `(guest, host_bda, size, perm_bits)`.
    pub(crate) fn new_tiny(
        ctx: &Arc<Context>,
        l1_entries: u32,
        mappings: &[(u64, u64, u64, u64)],
    ) -> Result<Arc<Self>, Error> {
        let page_count = l1_entries
            .max(1)
            .checked_mul(L2_ENTRIES as u32)
            .ok_or(Error::Invalid("tiny page table size overflow"))?;
        let slots = u64::from(page_count) + 1;
        let bytes = slots * 8;
        let buffer = Buffer::page_table(ctx, bytes)?;
        assert_eq!(
            buffer.address & 0xFFF,
            0,
            "dense flat page table BDA must be 4 KiB aligned: {:#x}",
            buffer.address
        );
        let mapped = buffer.memory.mapped()?;
        assert_eq!(
            (mapped.as_ptr() as usize) % std::mem::align_of::<AtomicU64>(),
            0
        );
        unsafe {
            std::ptr::write_bytes(mapped.as_ptr(), 0, bytes as usize);
        }
        flush_wc_writes();
        let table = Arc::new(Self {
            ctx: ctx.clone(),
            address: buffer.address,
            page_count,
            state: RwLock::new(Backend::Dense(DenseBackend {
                buffer,
                ptr: mapped.cast::<AtomicU64>(),
                shadow: vec![0u64; page_count as usize].into_boxed_slice(),
            })),
        });
        for &(guest, host_bda, size, perm_bits) in mappings {
            table.map(guest, host_bda, size, perm_bits, 0)?;
        }
        Ok(table)
    }

    pub fn address(&self) -> u64 {
        self.address
    }

    pub fn page_count(&self) -> u32 {
        self.page_count
    }

    /// Retain backing buffers as private read-only uses for short-lived
    /// dense private page tables (`SceneCompaction`).
    pub fn physical_uses(&self) -> Vec<PhysicalUse> {
        let state = self.state.read().unwrap();
        match &*state {
            Backend::Dense(dense) => vec![PhysicalUse {
                range: PhysicalSlice::private(
                    Span {
                        buffer: dense.buffer.clone(),
                        offset: 0,
                        len: dense.buffer.size,
                    },
                    false,
                ),
                write: false,
                read_role: PhysicalReadRole::Private,
            }],
            Backend::Sparse(_) => Vec::new(),
        }
    }

    pub(crate) fn map(
        &self,
        guest: u64,
        host_bda: u64,
        size: u64,
        perm_bits: u64,
        submitted: u64,
    ) -> Result<(), Error> {
        assert_eq!(
            (guest | size) & 0xFFF,
            0,
            "PageTable::map requires 4 KiB alignment: guest={guest:#x} size={size:#x}"
        );
        assert_eq!(
            host_bda & 0xFFF,
            0,
            "PageTable::map requires 4 KiB host BDA alignment: host_bda={host_bda:#x}"
        );
        if size == 0 {
            return Err(Error::Invalid("empty page table mapping"));
        }
        let limit = u64::from(self.page_count) << 12;
        let end = guest.checked_add(size).ok_or(Error::Address(guest))?;
        if end > limit {
            return Err(Error::Address(guest));
        }
        let perm = perm_bits & PTE_PERM_MASK;
        let first_page = (guest >> 12) as usize;
        let total_pages = (size >> 12) as usize;
        let mut state = self.state.write().unwrap();
        match &mut *state {
            Backend::Dense(dense) => {
                for k in 0..total_pages {
                    let pte = (host_bda + (k as u64) * PAGE_SIZE) | PTE_VALID | perm;
                    dense.shadow[first_page + k] = pte;
                    unsafe {
                        (&*dense.ptr.as_ptr().add(first_page + k)).store(pte, Ordering::Relaxed);
                    }
                }
                flush_wc_writes();
            }
            Backend::Sparse(sparse) => {
                let slab_entries = sparse.slab_entries;
                let slab_bytes = sparse.slab_bytes;
                let mut page = first_page;
                let mut host = host_bda;
                let mut rem = total_pages;
                let mut pending_binds: Vec<vk::SparseMemoryBind> = Vec::new();
                let mut new_slabs = Vec::new();
                while rem > 0 {
                    let slab_idx = page / slab_entries;
                    let in_slab = page % slab_entries;
                    let count = rem.min(slab_entries - in_slab);
                    if let Some(slab) = sparse.slabs.get_mut(&slab_idx) {
                        for k in 0..count {
                            let pte = (host + (k as u64) * PAGE_SIZE) | PTE_VALID | perm;
                            slab.shadow[in_slab + k] = pte;
                            unsafe {
                                (&*slab.ptr.as_ptr().add(in_slab + k))
                                    .store(pte, Ordering::Relaxed);
                            }
                        }
                    } else {
                        let (memory, memory_offset, ptr) = sparse.alloc_slab(&self.ctx)?;
                        let mut shadow = vec![0u64; slab_entries].into_boxed_slice();
                        for k in 0..count {
                            let pte = (host + (k as u64) * PAGE_SIZE) | PTE_VALID | perm;
                            shadow[in_slab + k] = pte;
                            unsafe {
                                (&*ptr.as_ptr().add(in_slab + k)).store(pte, Ordering::Relaxed);
                            }
                        }
                        new_slabs.push((slab_idx, SparseSlab { ptr, shadow }));
                        pending_binds.push(
                            vk::SparseMemoryBind::default()
                                .resource_offset((slab_idx as u64) * slab_bytes)
                                .size(slab_bytes)
                                .memory(memory)
                                .memory_offset(memory_offset),
                        );
                    }
                    page += count;
                    host += (count as u64) * PAGE_SIZE;
                    rem -= count;
                }
                flush_wc_writes();
                if !pending_binds.is_empty() {
                    sparse.submit_binds(&self.ctx, &pending_binds, submitted)?;
                    // A failed allocation or bind must not make a later map
                    // treat an unbound slab as resident.
                    sparse.slabs.extend(new_slabs);
                }
            }
        }
        Ok(())
    }

    /// Clear PTEs for `[guest .. guest + size)`. The caller (`Device::unmap`) MUST
    /// have already waited for all in-flight GPU work to complete before calling this.
    pub fn unmap(&self, guest: u64, size: u64) {
        if size == 0 {
            return;
        }
        debug_assert_eq!((guest | size) & 0xFFF, 0);
        let limit = u64::from(self.page_count) << 12;
        let Some(end) = guest.checked_add(size) else {
            return;
        };
        let end = end.min(limit);
        if guest >= end {
            return;
        }
        let first_page = (guest >> 12) as usize;
        let total_pages = ((end - guest) >> 12) as usize;
        let mut state = self.state.write().unwrap();
        match &mut *state {
            Backend::Dense(dense) => {
                for k in 0..total_pages {
                    dense.shadow[first_page + k] = 0;
                    unsafe {
                        (&*dense.ptr.as_ptr().add(first_page + k)).store(0, Ordering::Relaxed);
                    }
                }
            }
            Backend::Sparse(sparse) => {
                let slab_entries = sparse.slab_entries;
                let mut page = first_page;
                let mut rem = total_pages;
                while rem > 0 {
                    let slab_idx = page / slab_entries;
                    let in_slab = page % slab_entries;
                    let count = rem.min(slab_entries - in_slab);
                    if let Some(slab) = sparse.slabs.get_mut(&slab_idx) {
                        for k in 0..count {
                            slab.shadow[in_slab + k] = 0;
                            unsafe {
                                (&*slab.ptr.as_ptr().add(in_slab + k)).store(0, Ordering::Relaxed);
                            }
                        }
                    }
                    page += count;
                    rem -= count;
                }
            }
        }
        flush_wc_writes();
    }

    #[inline]
    fn read_shadow_pte(state: &Backend, page_idx: usize) -> u64 {
        match state {
            Backend::Dense(dense) => dense.shadow[page_idx],
            Backend::Sparse(sparse) => {
                let slab_idx = page_idx / sparse.slab_entries;
                let in_slab = page_idx % sparse.slab_entries;
                sparse
                    .slabs
                    .get(&slab_idx)
                    .map_or(0, |slab| slab.shadow[in_slab])
            }
        }
    }

    /// Fast CPU translation matching the GPU shader walk (`BoundSelector::visit`).
    /// `access` uses `ampere_spirv::ACCESS_READ` / `ACCESS_WRITE` bit positions.
    pub fn translate_host(&self, guest: u64, bytes: u64, access: u32) -> Option<u64> {
        if bytes == 0 {
            return None;
        }
        guest.checked_add(bytes)?;
        let page_idx = usize::try_from(guest >> 12).ok()?;
        if page_idx >= self.page_count as usize {
            return None;
        }
        let off = guest & (PAGE_SIZE - 1);
        if off.checked_add(bytes)? > PAGE_SIZE {
            return None;
        }
        let state = self.state.read().unwrap();
        let pte = Self::read_shadow_pte(&state, page_idx);
        if pte & PTE_VALID == 0 || (((pte as u32) >> 2) & access) != access {
            return None;
        }
        (pte & PTE_ADDR_MASK).checked_add(off)
    }

    /// Translate `[guest, guest + bytes)` to a single contiguous physical base
    /// when every covered page is valid, grants `access`, and maps contiguously.
    pub fn translate_host_contiguous(&self, guest: u64, bytes: u64, access: u32) -> Option<u64> {
        if bytes == 0 {
            return None;
        }
        let end = guest.checked_add(bytes)?;
        let state = self.state.read().unwrap();
        let mut cursor = guest;
        let mut base: Option<u64> = None;
        while cursor < end {
            let page_idx = usize::try_from(cursor >> 12).ok()?;
            if page_idx >= self.page_count as usize {
                return None;
            }
            let pte = Self::read_shadow_pte(&state, page_idx);
            if pte & PTE_VALID == 0 || (((pte as u32) >> 2) & access) != access {
                return None;
            }
            let off = cursor & (PAGE_SIZE - 1);
            let phys = (pte & PTE_ADDR_MASK).checked_add(off)?;
            let span = (PAGE_SIZE - off).min(end - cursor);
            match base {
                None => base = Some(phys),
                Some(first) => {
                    if first.checked_add(cursor - guest)? != phys {
                        return None;
                    }
                }
            }
            cursor += span;
        }
        let first = base?;
        first.checked_add(bytes)?;
        Some(first)
    }
}
