mod buffers;
mod call;
mod event;
mod objects;
mod ownership {
    //! The live mapping owner maintains reverse physical-page membership.
    //! Admitted immutable Index snapshots do not copy this retirement index.
    use super::*;
    use std::ops::Range;

    impl Pools {
        pub(super) fn insert_page(&mut self, va: u64, pool: Arc<Pool>, offset: u64) {
            debug_assert!(!self.pages.contains_key(&va));
            self.mapped_pages.entry(pool.serial).or_default().insert(va);
            if pool.source.is_some() {
                self.cpu_pages.insert(va);
            }
            self.pages.insert(va, (pool, offset));
        }

        pub(super) fn remove_page(&mut self, va: u64) {
            if let Some((pool, _)) = self.pages.remove(&va) {
                let pages = self.mapped_pages.get_mut(&pool.serial).unwrap();
                pages.remove(&va);
                if pages.is_empty() {
                    self.mapped_pages.remove(&pool.serial);
                }
            }
            self.cpu_pages.remove(&va);
        }

        pub(super) fn retirement_pages(&self, pool: &Pool) -> BTreeSet<u64> {
            self.mapped_pages
                .get(&pool.serial)
                .into_iter()
                .flatten()
                .copied()
                .chain(
                    self.pages
                        .range(pool.address..pool.address + pool.size)
                        .map(|(&va, _)| va),
                )
                .collect()
        }

        pub(in crate::graphics::guest_memory) fn backing_ranges(
            &self,
            serial: u64,
        ) -> impl Iterator<Item = Range<u64>> {
            let mut pages = self
                .mapped_pages
                .get(&serial)
                .into_iter()
                .flatten()
                .copied()
                .peekable();
            std::iter::from_fn(move || {
                let start = pages.next()?;
                let mut end = start + PAGE;
                while pages.peek() == Some(&end) {
                    pages.next();
                    end += PAGE;
                }
                Some(start..end)
            })
        }
    }
}
mod read {
    //! Admission lends the original pool geometry and mapping revocation proof.
    use super::*;

    #[derive(Clone)]
    pub(in crate::graphics::guest_memory) struct ReadPools {
        index: Arc<Index>,
        pub(in crate::graphics::guest_memory) revision: u64,
    }

    impl std::ops::Deref for ReadPools {
        type Target = Index;
        fn deref(&self) -> &Index {
            &self.index
        }
    }

    /// A borrowed pool index and its original mapping revision. Detached users
    /// still hold a live metadata loan while constructing shared geometry.
    #[derive(Clone, Copy)]
    pub(in crate::graphics::guest_memory) struct GeometryPools<'a> {
        pub index: &'a Index,
        pub revision: u64,
    }

    impl ReadPools {
        pub fn geometry(&self) -> GeometryPools<'_> {
            GeometryPools {
                index: self,
                revision: self.revision,
            }
        }
    }

    impl Pools {
        pub fn geometry(&self) -> GeometryPools<'_> {
            GeometryPools {
                index: self,
                revision: self.descriptor_map,
            }
        }

        pub(in crate::graphics::guest_memory) fn reader(&self) -> ReadPools {
            ReadPools {
                index: self.index.clone(),
                revision: self.descriptor_map,
            }
        }
    }
}
mod storage;
use buffers::Buffer;
pub(in crate::graphics) use buffers::Directory as BufferDirectory;
pub(in crate::graphics) use event::EventWord;
pub(in crate::graphics) use objects::BufferObjects;
pub(super) use read::{GeometryPools, ReadPools};

/// Shared read-only view of the live SDK memory-pool table, independent of `owners.gpu`.
#[derive(Clone, Default)]
pub(in crate::graphics) struct PoolObjects(objects::Entries);

impl PoolObjects {
    pub(super) fn range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<(Arc<Pool>, u64), BootFault> {
        let p = self.0.require(object)?;
        if p.flags & GPU_NO_ACCESS != 0 {
            return Err(fault(("NVN pool is not GPU accessible", object)));
        }
        let storage = p.range(offset, size)?;
        Ok((p, storage))
    }
}

use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const PAGE: u64 = 65536;
const GPU_BASE: u64 = 0x80_0000_0000;
const GPU_END: u64 = GPU_BASE + (64 << 30);
const CPU_NO_ACCESS: u32 = 1;
const GPU_NO_ACCESS: u32 = 8;
const PHYSICAL: u32 = 0x100;
const VIRTUAL: u32 = 0x200;

pub(super) struct Pool {
    book: Arc<()>,
    pub serial: u64,
    pub address: u64,
    pub size: u64,
    pub flags: u32,
    /// A GPU-only physical allocation retains no CPU alias.
    pub source: Option<u64>,
    physical_registration: Option<nvn::GuestRegistration>,
    pub(super) native: Option<nvn::Pool>,
    canonical: Option<memory::CanonicalView>,
    directly_mapped: bool,
    live: AtomicBool,
}

pub(super) struct StorageSpan {
    pub pool: Arc<Pool>,
    pub offset: u64,
    pub bytes: u64,
}

impl Pool {
    pub(super) fn direct_publication(&self, single_page: bool) -> bool {
        // A CPU fault needs one page now. Let the transfer engine bring
        // bulk SDK observations into cacheable memory instead of reading
        // an entire uncached Vulkan mapping under the publication lock.
        self.native
            .as_ref()
            .is_some_and(|p| p.has_raw_host_mapping() && (single_page || !p.raw_reads_prefer_dma()))
    }

    pub(super) fn has_mapped_raw(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(nvn::Pool::has_raw_host_mapping)
    }

    pub fn is_virtual(&self) -> bool {
        self.flags & VIRTUAL != 0
    }

    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    pub(super) fn is_direct_coherent(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(nvn::Pool::is_host_imported)
    }

    pub(super) fn ensure_backed(&self, offset: u64, size: u64) -> Result<(), BootFault> {
        if let Some(native) = &self.native {
            native.ensure_backed(offset, size).map_err(fault)?;
        }
        Ok(())
    }

    pub(super) fn canonical_view(&self) -> Option<&memory::CanonicalView> {
        self.canonical.as_ref()
    }

    pub fn range(&self, offset: u64, size: u64) -> Result<u64, BootFault> {
        fit(offset, size, self.size)?;
        add(self.address, offset)
    }

    pub(super) fn cpu(&self) -> Option<u64> {
        self.source.filter(|_| self.flags & CPU_NO_ACCESS == 0)
    }

    pub fn physical(&self, offset: u64, size: u64) -> Result<nvn::PhysicalSlice, BootFault> {
        self.native
            .as_ref()
            .ok_or_else(|| fault(("NVN pool has no physical storage", self.serial)))?
            .slice(offset, size)
            .map_err(fault)
    }

    pub fn cpu_slice(&self, start: u64, size: u64) -> Result<nvn::PhysicalSlice, BootFault> {
        let base = self
            .source
            .ok_or_else(|| fault(("NVN pool has no CPU storage", self.serial)))?;
        self.physical(start - base, size)
    }

    pub(super) fn cpu_physical_range(
        &self,
        range: &std::ops::Range<u64>,
    ) -> Option<std::ops::Range<u64>> {
        let base = self.source?;
        let phys = self.native.as_ref()?.address();
        let start = phys + (range.start - base);
        let end = phys + (range.end - base);
        Some(start..end)
    }
}

#[derive(Default)]
pub(super) struct Pools {
    entries: objects::Entries,
    buffers: buffers::Shared,
    mapped_pages: BTreeMap<u64, BTreeSet<u64>>,
    index: Arc<Index>,
    next_va: u64,
    pub(super) descriptor_map: u64,
}

/// Original pool address metadata is lent unchanged at admission. New pools
/// publish a new index; remapping and retirement retain the metadata write lease.
#[derive(Clone, Default)]
pub(super) struct Index {
    book: Arc<()>,
    addresses: BTreeMap<u64, Arc<Pool>>,
    pages: BTreeMap<u64, (Arc<Pool>, u64)>,
    cpu_pages: BTreeSet<u64>,
    physical_ranges: Vec<(u64, u64, u64)>,
    physical_ranges_rev: u64,
    pub(super) serial: u64,
}

impl std::ops::Deref for Pools {
    type Target = Index;
    fn deref(&self) -> &Index {
        &self.index
    }
}

impl std::ops::DerefMut for Pools {
    fn deref_mut(&mut self) -> &mut Index {
        Arc::make_mut(&mut self.index)
    }
}

impl Index {
    pub fn find(&self, address: u64, size: u64) -> Option<&Arc<Pool>> {
        self.addresses
            .range(..=address)
            .next_back()
            .map(|(_, pool)| pool)
            .filter(|p| {
                p.flags & GPU_NO_ACCESS == 0
                    && address < p.address + p.size
                    && size <= p.size - (address - p.address)
            })
    }

    pub fn lookup(&self, address: u64, size: u64) -> Result<&Arc<Pool>, BootFault> {
        self.find(address, size)
            .ok_or_else(|| fault(("NVN GPU address outside a live pool", address, size)))
    }

    #[inline]
    pub(in crate::graphics::guest_memory) fn physical_ranges(&self) -> &[(u64, u64, u64)] {
        &self.physical_ranges
    }

    #[inline]
    pub(in crate::graphics::guest_memory) fn physical_ranges_rev(&self) -> u64 {
        self.physical_ranges_rev
    }
}

impl Pools {
    pub fn get(&self, object: u64) -> Result<Arc<Pool>, BootFault> {
        self.entries.require(object)
    }

    fn install(
        &mut self,
        device: &mut nvn::Device,
        call: &Call<'_>,
        object: u64,
        guest: u64,
        size: u64,
        flags: u32,
    ) -> Result<bool, BootFault> {
        let virtual_ = flags & VIRTUAL != 0;
        let physical = flags & PHYSICAL != 0;
        if size == 0
            || (physical && virtual_)
            || ((physical || virtual_) && size % PAGE != 0)
            || (virtual_ && (guest != 0 || flags & CPU_NO_ACCESS == 0))
            || (!virtual_
                && (guest == 0 || !guest.checked_add(size).is_some_and(|e| e <= GPU_BASE)))
        {
            return Ok(false);
        }
        if self.entries.contains(object)? {
            return Err(fault(("initialize a live NVN memory pool", object)));
        }
        let gpu_only = flags & CPU_NO_ACCESS != 0;
        let address = if virtual_ || (physical && gpu_only) {
            self.next_va.max(GPU_BASE)
        } else {
            guest
        };
        let end = add(address, size)?;
        if end > GPU_END {
            return Err(fault("NVN GPU address window exhausted"));
        }
        if self
            .addresses
            .range(..end)
            .next_back()
            .is_some_and(|(_, p)| p.address + p.size > address)
        {
            return Err(unsupported(
                "nvnMemoryPoolInitialize",
                "overlapping CPU imports",
            ));
        }
        let source = (!virtual_ && !(physical && gpu_only)).then_some(guest);
        if let Some(source) = source {
            let readable =
                crate::active::with_space(|s| Ok(s.readable(memory::GuestAddr::new(source), size)))
                    .map_err(fault)?;
            if !readable {
                return Err(fault(("unreadable NVN pool storage", source, size)));
            }
        }
        let serial = add(self.serial, 1)?;
        let directly_mapped = !virtual_ && flags & GPU_NO_ACCESS == 0;
        let mut canonical = None;
        let native = if !virtual_ && !gpu_only {
            let mut imported = None;
            let align = device.host_import_alignment();
            if align.is_none() && !physical {
                return Err(fault("direct host import unavailable for CPU-accessible pool"));
            }
            if let Some(align) = align {
                let aligned = guest % align == 0 && size % align == 0;
                if !aligned && !physical {
                    return Err(fault((
                        "CPU-accessible NVN pool violates direct host import alignment",
                        guest,
                        size,
                    )));
                }
                if aligned {
                    let lease = crate::active::with_space(|s| {
                        Ok(s.host_import_lease(memory::GuestAddr::new(guest), size, align))
                    })
                    .map_err(fault)?;
                    if lease.is_none() && !physical {
                        return Err(fault((
                            "CPU-accessible NVN pool lacks shared memfd backing",
                            guest,
                            size,
                        )));
                    }
                    if let Some(lease) = lease {
                        let view = lease.view();
                        let memfd = lease.memfd();
                        let file_offset = lease.file_offset();
                        let chunk_live_exports = lease.chunk_live_exports();
                        let (
                            canon_base,
                            canon_ptr,
                            memfd_len,
                            len,
                            chunk_epochs,
                            slab_owner,
                            pool_pin,
                        ) = lease.into_owners();
                        let pool = device
                            .pool_host_imported(
                                canon_base,
                                canon_ptr,
                                memfd_len,
                                len,
                                memfd,
                                file_offset,
                                chunk_epochs,
                                chunk_live_exports,
                                slab_owner,
                                pool_pin,
                            )
                            .map_err(fault)?;
                        if pool.is_none() && !physical {
                            return Err(fault((
                                "CPU-accessible NVN pool direct host import declined",
                                guest,
                                size,
                            )));
                        }
                        if let Some(pool) = pool {
                            canonical = Some(view);
                            imported = Some(pool);
                        }
                    }
                }
            }
            match imported {
                Some(pool) => Some(pool),
                None => (physical || directly_mapped)
                    .then(|| device.pool(size, true))
                    .transpose()
                    .map_err(fault)?,
            }
        } else {
            (physical || directly_mapped)
                .then(|| device.pool(size, !gpu_only))
                .transpose()
                .map_err(fault)?
        };
        let physical_registration = native
            .as_ref()
            .map(|pool| pool.guest_registration(serial, source))
            .transpose()
            .map_err(fault)?;
        let mut bytes = [0; 56];
        bytes[..4].copy_from_slice(b"POOL");
        put32(&mut bytes, 4, flags);
        put64(&mut bytes, 8, address);
        put64(&mut bytes, 16, size);
        put64(&mut bytes, 24, guest);
        if address >= GPU_BASE {
            put64(&mut bytes, 40, size);
        }
        if directly_mapped {
            device
                .map(address, native.as_ref().unwrap(), 0, size)
                .map_err(fault)?;
        }
        let write = (|| {
            if let Some(pool_native) = &native {
                if physical && gpu_only {
                    let range = pool_native.slice(0, size).map_err(fault)?;
                    device
                        .record_direct(|r| r.clear_physical(&range, 0))
                        .map_err(fault)?;
                    device.flush_direct().map_err(fault)?;
                } else if canonical.is_none()
                    && let Some(src_guest) = source
                {
                    upload_initial_pool_ram(device, pool_native, src_guest, size)?;
                }
            }
            call.write(object, &bytes)
        })();
        if let Err(error) = write {
            if directly_mapped {
                device.unmap(address).map_err(fault)?;
            }
            return Err(error);
        }
        let pool = Arc::new(Pool {
            book: self.book.clone(),
            serial,
            address,
            size,
            flags,
            source,
            physical_registration,
            native,
            canonical,
            directly_mapped,
            live: AtomicBool::new(true),
        });
        self.serial = serial;
        if address >= GPU_BASE {
            self.next_va = end;
        }
        self.addresses.insert(address, pool.clone());
        if let Some(range) = pool.physical_range() {
            let pos = self
                .physical_ranges
                .partition_point(|&(s, _, _)| s < range.start);
            self.physical_ranges
                .insert(pos, (range.start, range.end, pool.serial));
            self.physical_ranges_rev = self.physical_ranges_rev.wrapping_add(1);
        }
        if let Some(registration) = &pool.physical_registration {
            registration.publish(&pool);
        }
        self.entries.insert(object, pool)?;
        Ok(true)
    }

    fn remove(
        &mut self,
        device: &mut nvn::Device,
        call: &Call<'_>,
        object: u64,
        descriptors: &mut super::descriptor::Descriptors,
    ) -> Result<Option<Arc<Pool>>, BootFault> {
        let Some(pool) = self.entries.get(object)? else {
            return Ok(None);
        };
        let mut bytes = call.read(object, 56)?;
        let reservation = u64_at(&bytes, 24);
        bytes[..4].fill(0);
        put64(&mut bytes, 8, reservation);
        put64(&mut bytes, 40, 0);
        call.write(object, &bytes)?;
        pool.live.store(false, Ordering::Release);
        descriptors.retire(pool.serial)?;
        for va in self.retirement_pages(&pool) {
            let next = add(self.descriptor_map, 1)?;
            device.unmap(va).map_err(fault)?;
            self.remove_page(va);
            self.descriptor_map = next;
        }
        if pool.directly_mapped {
            device.unmap(pool.address).map_err(fault)?;
        }
        if pool.is_direct_coherent() {
            let _ = device.retire();
        }
        self.addresses.remove(&pool.address);
        if pool.physical_range().is_some() {
            let before = self.physical_ranges.len();
            self.physical_ranges.retain(|&(_, _, s)| s != pool.serial);
            if self.physical_ranges.len() != before {
                self.physical_ranges_rev = self.physical_ranges_rev.wrapping_add(1);
            }
        }
        if let Some(registration) = &pool.physical_registration {
            registration.retire();
        }
        self.entries.remove(object)
    }

    fn map_virtual(
        &mut self,
        device: &mut nvn::Device,
        call: &Call<'_>,
        object: u64,
        address: u64,
        count: u64,
        aliases: &aliases::Registry,
    ) -> Result<bool, BootFault> {
        let target = self.get(object)?;
        if target.flags & VIRTUAL == 0 || count > i32::MAX as u64 || (count != 0 && address == 0) {
            return Ok(false);
        }
        let bytes = if count == 0 {
            Vec::new()
        } else {
            call.read(address, length(count * 40)?)?
        };
        let mut plans = Vec::new();
        for row in bytes.chunks_exact(40) {
            let backing = u64_at(row, 0);
            let src = u64_at(row, 8);
            let dst = u64_at(row, 16);
            let size = u64_at(row, 24);
            if size == 0 || (src | dst | size) % PAGE != 0 || fit(dst, size, target.size).is_err() {
                return Ok(false);
            }
            let source = if backing == 0 {
                None
            } else {
                let Some(p) = self.entries.get(backing)?.filter(|p| {
                    p.flags & PHYSICAL != 0 && p.native.is_some() && fit(src, size, p.size).is_ok()
                }) else {
                    return Ok(false);
                };
                Some(p)
            };
            plans.push((target.address + dst, size, source, src));
        }
        // Each page is a stable mapping witness. An unrelated remap never
        // replaces receipts for the untouched pages of a formerly larger run.
        for (start, size, source, src) in plans {
            for offset in (0..size).step_by(PAGE as usize) {
                let va = start + offset;
                let at = src + offset;
                let next = add(self.descriptor_map, 1)?;
                if let Some((old, old_at)) = self.pages.get(&va) {
                    if source
                        .as_ref()
                        .is_some_and(|p| p.serial == old.serial && at == *old_at)
                    {
                        continue;
                    }
                    aliases.mapping_changed(va..va + PAGE)?;
                    device.unmap(va).map_err(fault)?;
                    self.remove_page(va);
                    // A failed replacement still removed the old page.
                    self.descriptor_map = next;
                }
                if let Some(p) = &source {
                    aliases.mapping_changed(va..va + PAGE)?;
                    device
                        .map(va, p.native.as_ref().unwrap(), at, PAGE)
                        .map_err(fault)?;
                    self.insert_page(va, p.clone(), at);
                }
                self.descriptor_map = next;
            }
        }
        aliases.update_pools(self.reader())?;
        Ok(true)
    }
}

impl Resources {
    pub(in crate::graphics) fn pool_objects(&self) -> PoolObjects {
        PoolObjects(self.pools.entries.clone())
    }

    pub(in crate::graphics) fn pool_range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, BootFault> {
        let p = self.pools.get(object)?;
        if p.flags & GPU_NO_ACCESS != 0 {
            return Err(fault(("NVN pool is not GPU accessible", object)));
        }
        p.range(offset, size)
    }

    pub(in crate::graphics) fn pool_range_for_address(
        &self,
        address: u64,
        size: u64,
    ) -> Option<(u64, std::ops::Range<u64>)> {
        let pool = self.pools.find(address, size)?;
        if pool.is_virtual() {
            let span = self.pools.contiguous_storage(&pool, address, size)?;
            return Some((span.pool.serial, span.offset..span.offset + span.bytes));
        }
        let off = address - pool.address;
        Some((pool.serial, off..off + size))
    }

    pub(in crate::graphics) fn pool_extent_for_address(
        &self,
        address: u64,
        size: u64,
    ) -> Option<(u64, u64, u64, std::ops::Range<u64>, bool)> {
        let pool = self.pools.find(address, size)?;
        if pool.is_virtual() {
            let span = self.pools.contiguous_storage(&pool, address, size)?;
            return Some((
                address,
                address.saturating_add(size),
                span.pool.serial,
                span.offset..span.offset + span.bytes,
                true,
            ));
        }
        let off = address - pool.address;
        Some((
            pool.address,
            pool.address.saturating_add(pool.size),
            pool.serial,
            off..off + size,
            false,
        ))
    }
}

fn upload_initial_pool_ram(
    device: &mut nvn::Device,
    native: &nvn::Pool,
    guest: u64,
    size: u64,
) -> Result<(), BootFault> {
    let full = native.slice(0, size).map_err(fault)?;
    device
        .record_direct(|r| r.clear_physical(&full, 0))
        .map_err(fault)?;
    const CHUNK: u64 = 1 << 20;
    const SUBPAGE: usize = 4096;
    let mut scratch = vec![0u8; CHUNK.min(size) as usize];
    let mut offset = 0u64;
    while offset < size {
        let len = CHUNK.min(size - offset) as usize;
        crate::active::with_space(|s| s.read(memory::GuestAddr::new(guest + offset), &mut scratch[..len]))
            .map_err(|detail| BootFault::Memory { detail })?;
        let mut cursor = 0usize;
        while cursor < len {
            while cursor < len {
                let end = (cursor + SUBPAGE).min(len);
                if scratch[cursor..end].iter().any(|&b| b != 0) {
                    break;
                }
                cursor = end;
            }
            if cursor >= len {
                break;
            }
            let run_start = cursor;
            while cursor < len {
                let end = (cursor + SUBPAGE).min(len);
                if !scratch[cursor..end].iter().any(|&b| b != 0) {
                    break;
                }
                cursor = end;
            }
            let slice = native
                .slice(offset + run_start as u64, (cursor - run_start) as u64)
                .map_err(fault)?;
            let bytes = &scratch[run_start..cursor];
            device
                .record_direct(|r| r.upload_physical(&slice, bytes))
                .map_err(fault)?;
        }
        offset += len as u64;
    }
    device.flush_direct().map_err(fault)?;
    Ok(())
}
