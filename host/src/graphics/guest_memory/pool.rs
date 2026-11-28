mod buffers;
mod call;
mod event;
mod objects;
mod ownership;
mod read;
mod storage;
use buffers::Buffer;
pub(super) use buffers::Choice as BufferChoice;
pub(in crate::graphics) use buffers::Directory as BufferDirectory;
pub(in crate::graphics) use event::EventWord;
pub(in crate::graphics) use objects::BufferObjects;
pub(super) use read::{GeometryPools, ReadPools};

use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

const PAGE: u64 = 65536;
const GPU_BASE: u64 = 0x80_0000_0000;
const GPU_END: u64 = GPU_BASE + (64 << 30);
const CPU_NO_ACCESS: u32 = 1;
const CPU_CACHED: u32 = 4;
const GPU_NO_ACCESS: u32 = 8;
const GPU_CACHED: u32 = 0x20;
const PHYSICAL: u32 = 0x100;
const VIRTUAL: u32 = 0x200;

// Private fault attribution: reconstruct SDK ownership at the failing VA
// without depending on a still-live device or reading any guest bytes.
static TRACE_OWNERS: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("ZELDA_NVN_TRACE_BUFFER_OWNERS").is_some());
static AUDIT_POOLS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
    std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").as_deref() == Some("1".as_ref())
});

pub(super) struct Pool {
    book: Arc<()>,
    pub serial: u64,
    pub address: u64,
    pub size: u64,
    pub flags: u32,
    /// A GPU-only physical allocation retains no CPU alias.
    pub source: Option<u64>,
    physical_registration: Option<nvn::GuestRegistration>,
    native: Option<nvn::Pool>,
    directly_mapped: bool,
    live: AtomicBool,
    largest_buffer: AtomicU64,
}

pub(super) struct StorageSpan {
    pub pool: Arc<Pool>,
    pub offset: u64,
    pub bytes: u64,
}

impl Pool {
    pub(super) fn retire_launch_plans(&self) {
        if let Some(native) = &self.native {
            native.retire_launch_plans();
        }
    }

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

    pub(super) fn memory_properties(&self) -> u32 {
        self.native
            .as_ref()
            .map_or(0, |p| p.memory_properties().as_raw())
    }

    pub fn is_virtual(&self) -> bool {
        self.flags & VIRTUAL != 0
    }

    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    pub(super) fn direct_cached_seed(&self) -> bool {
        self.flags == (CPU_CACHED | GPU_CACHED) && self.directly_mapped && self.is_live()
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
    pub(super) closing: BTreeMap<u64, super::retirement::Closing>,
    buffers: buffers::Shared,
    mapped_pages: BTreeMap<u64, BTreeSet<u64>>,
    index: Arc<Index>,
    next_va: u64,
    pub(super) descriptor_map: super::descriptor::Generation,
}

/// Original pool address metadata is lent unchanged at admission. New pools
/// publish a new index; remapping and retirement retain the metadata write lease.
#[derive(Clone, Default)]
pub(super) struct Index {
    book: Arc<()>,
    addresses: BTreeMap<u64, Arc<Pool>>,
    pages: BTreeMap<u64, (Arc<Pool>, u64)>,
    cpu_pages: BTreeSet<u64>,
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
        let native = (physical || directly_mapped)
            .then(|| device.pool(size, !gpu_only))
            .transpose()
            .map_err(fault)?;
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
            if physical && gpu_only {
                let range = native.as_ref().unwrap().slice(0, size).map_err(fault)?;
                let clear = device
                    .compile(|r| r.clear_physical(&range, 0))
                    .map_err(fault)?;
                device.submit(&[clear]).map_err(fault)?;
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
            directly_mapped,
            live: AtomicBool::new(true),
            largest_buffer: Default::default(),
        });
        self.serial = serial;
        if address >= GPU_BASE {
            self.next_va = end;
        }
        self.addresses.insert(address, pool.clone());
        if *TRACE_OWNERS || *AUDIT_POOLS {
            eprintln!(
                "nvn.pool_owner install serial={serial} address={address:x} bytes={size:x} flags={flags:x} physical={:?} memory_flags={:#x} lease_bytes={}",
                pool.physical_range(),
                pool.memory_properties(),
                pool.native.as_ref().map_or(0, nvn::Pool::allocation_bytes)
            );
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
            let next = add(self.descriptor_map.number(), 1)?;
            device.unmap(va).map_err(fault)?;
            self.remove_page(va);
            self.descriptor_map.advance(next);
        }
        if pool.directly_mapped {
            device.unmap(pool.address).map_err(fault)?;
        }
        self.addresses.remove(&pool.address);
        if *TRACE_OWNERS || *AUDIT_POOLS {
            eprintln!("nvn.pool_owner retire serial={}", pool.serial);
        }
        if let Some(registration) = &pool.physical_registration {
            registration.retire();
        }
        self.closing.remove(&pool.serial);
        self.entries.remove(object)
    }

    fn map_virtual(
        &mut self,
        device: &mut nvn::Device,
        call: &Call<'_>,
        object: u64,
        address: u64,
        count: u64,
        images: &residency::Registry,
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
                let next = add(self.descriptor_map.number(), 1)?;
                if let Some((old, old_at)) = self.pages.get(&va) {
                    if source
                        .as_ref()
                        .is_some_and(|p| p.serial == old.serial && at == *old_at)
                    {
                        continue;
                    }
                    images.mapping_changed(va..va + PAGE)?;
                    device.unmap(va).map_err(fault)?;
                    self.remove_page(va);
                    // A failed replacement still removed the old page.
                    self.descriptor_map.advance(next);
                }
                if let Some(p) = &source {
                    images.mapping_changed(va..va + PAGE)?;
                    device
                        .map(va, p.native.as_ref().unwrap(), at, PAGE)
                        .map_err(fault)?;
                    self.insert_page(va, p.clone(), at);
                }
                self.descriptor_map.advance(next);
            }
        }
        Ok(true)
    }
}

impl Resources {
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

    pub(in crate::graphics) fn pool_remaining(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, BootFault> {
        let p = self.pools.get(object)?;
        fit(offset, size, p.size)?;
        Ok(p.size - offset)
    }
}
