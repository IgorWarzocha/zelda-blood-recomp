mod call;

use super::*;
use std::{collections::BTreeMap, sync::Arc};

const PAGE: u64 = 65536;
const GPU_BASE: u64 = 0x80_0000_0000;
const GPU_END: u64 = GPU_BASE + (64 << 30);
const CPU_NO_ACCESS: u32 = 1;
const GPU_NO_ACCESS: u32 = 8;
const PHYSICAL: u32 = 0x100;
const VIRTUAL: u32 = 0x200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::graphics) struct BufferRange {
    pub address: u64,
    pub size: u64,
}

pub(super) struct Pool {
    pub serial: u64,
    pub address: u64,
    pub size: u64,
    pub flags: u32,
    /// A GPU-only physical allocation retains no CPU alias.
    pub source: Option<u64>,
    native: Option<nvn::Pool>,
    directly_mapped: bool,
}

pub(super) struct StorageSpan {
    pub pool: Arc<Pool>,
    pub offset: u64,
    pub bytes: u64,
}

impl Pool {
    pub fn is_virtual(&self) -> bool {
        self.flags & VIRTUAL != 0
    }

    pub fn range(&self, offset: u64, size: u64) -> Result<u64, BootFault> {
        fit(offset, size, self.size)?;
        add(self.address, offset)
    }

    fn cpu(&self) -> Option<u64> {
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
}

pub(super) struct Buffer {
    pool: Arc<Pool>,
    object: u64,
    offset: u64,
    size: u64,
}

#[derive(Default)]
pub(super) struct Pools {
    entries: BTreeMap<u64, Arc<Pool>>,
    addresses: BTreeMap<u64, Arc<Pool>>,
    buffers: BTreeMap<u64, Buffer>,
    pages: BTreeMap<u64, (Arc<Pool>, u64)>,
    serial: u64,
    next_va: u64,
    descriptor_map_revision: u64,
}

impl Pools {
    pub fn storage_spans(&self, start: u64, size: u64) -> Result<Vec<StorageSpan>, BootFault> {
        let owner = self.lookup(start, size)?;
        if !owner.is_virtual() {
            return Ok(vec![StorageSpan {
                pool: owner.clone(),
                offset: start - owner.address,
                bytes: size,
            }]);
        }
        let end = start + size;
        let mut cursor = start;
        let mut spans: Vec<StorageSpan> = Vec::new();
        while cursor < end {
            let page = cursor & !(PAGE - 1);
            let (pool, offset) = self
                .pages
                .get(&page)
                .ok_or_else(|| fault(("unmapped virtual texture storage", cursor)))?;
            let offset = offset + cursor - page;
            let bytes = end.min(page + PAGE) - cursor;
            if let Some(prev) = spans.last_mut()
                && prev.pool.serial == pool.serial
                && prev.offset + prev.bytes == offset
            {
                prev.bytes += bytes;
            } else {
                spans.push(StorageSpan {
                    pool: pool.clone(),
                    offset,
                    bytes,
                });
            }
            cursor += bytes;
        }
        Ok(spans)
    }
    pub fn descriptor_map_revision(&self) -> u64 {
        self.descriptor_map_revision
    }

    pub fn descriptor_spans(
        &self,
        pool: &Pool,
        offset: u64,
        size: u64,
    ) -> Vec<(u64, u64, u64, u64)> {
        let address = pool.address + offset;
        if !pool.is_virtual() {
            return vec![(address, pool.serial, offset, size)];
        }
        let end = address + size;
        self.pages
            .range((address & !(PAGE - 1))..end)
            .map(|(&va, (p, backing))| {
                let start = va.max(address);
                (
                    start,
                    p.serial,
                    backing + start - va,
                    end.min(va + PAGE) - start,
                )
            })
            .collect()
    }

    pub fn get(&self, object: u64) -> Result<&Arc<Pool>, BootFault> {
        self.entries
            .get(&object)
            .ok_or_else(|| fault(("unknown NVN memory pool", object)))
    }

    pub fn lookup(&self, address: u64, size: u64) -> Result<&Arc<Pool>, BootFault> {
        self.addresses
            .range(..=address)
            .next_back()
            .map(|(_, pool)| pool)
            .filter(|p| {
                p.flags & GPU_NO_ACCESS == 0
                    && address < p.address + p.size
                    && size <= p.size - (address - p.address)
            })
            .ok_or_else(|| fault(("NVN GPU address outside a live pool", address, size)))
    }

    /// Native validation establishes complete mappings, including virtual
    /// aliases. Coherency only selects independently CPU-backed intersections.
    pub fn cpu_spans(&self, start: u64, end: u64, mut visit: impl FnMut(&Arc<Pool>, u64, u64)) {
        let from = self
            .addresses
            .range(..=start)
            .next_back()
            .map_or(start, |(&a, _)| a);
        for (_, pool) in self.addresses.range(from..end) {
            let lo = start.max(pool.address);
            let hi = end.min(pool.address + pool.size);
            if lo >= hi {
                continue;
            }
            if pool.is_virtual() {
                for (&va, (backing, offset)) in self.pages.range((lo & !(PAGE - 1))..hi) {
                    if let Some(cpu) = backing.source {
                        let base = cpu + offset;
                        let start = base + lo.max(va) - va;
                        let end = base + hi.min(va + PAGE) - va;
                        visit(backing, start, end);
                    }
                }
            } else if pool.source.is_some() && pool.directly_mapped {
                visit(pool, lo, hi);
            }
        }
    }

    /// Descriptor slots alias by physical backing identity, never a wrapper address.
    pub fn slot(&self, address: u64) -> Result<(u64, u64), BootFault> {
        let p = self.lookup(address, 32)?;
        if p.flags & VIRTUAL != 0 {
            let base = address & !(PAGE - 1);
            let (source, offset) = self
                .pages
                .get(&base)
                .ok_or_else(|| fault(("unmapped NVN descriptor slot", address)))?;
            Ok((source.serial, offset + address - base))
        } else {
            Ok((p.serial, address - p.address))
        }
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
        if self.entries.contains_key(&object) {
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
            .then(|| device.pool(size))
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
            serial,
            address,
            size,
            flags,
            source,
            native,
            directly_mapped,
        });
        self.serial = serial;
        if address >= GPU_BASE {
            self.next_va = end;
        }
        self.addresses.insert(address, pool.clone());
        self.entries.insert(object, pool);
        Ok(true)
    }

    fn remove(
        &mut self,
        device: &mut nvn::Device,
        call: &Call<'_>,
        object: u64,
    ) -> Result<Option<Arc<Pool>>, BootFault> {
        let Some(pool) = self.entries.get(&object) else {
            return Ok(None);
        };
        let mut bytes = call.read(object, 56)?;
        let reservation = u64_at(&bytes, 24);
        bytes[..4].fill(0);
        put64(&mut bytes, 8, reservation);
        put64(&mut bytes, 40, 0);
        call.write(object, &bytes)?;
        let aliases = self
            .pages
            .iter()
            .filter(|&(&va, (p, _))| {
                p.serial == pool.serial || (va >= pool.address && va < pool.address + pool.size)
            })
            .map(|(&va, _)| va)
            .collect::<Vec<_>>();
        for va in aliases {
            device.unmap(va).map_err(fault)?;
            self.pages.remove(&va);
            self.descriptor_map_revision = add(self.descriptor_map_revision, 1)?;
        }
        if pool.directly_mapped {
            device.unmap(pool.address).map_err(fault)?;
        }
        self.addresses.remove(&pool.address);
        Ok(self.entries.remove(&object))
    }

    fn map_virtual(
        &mut self,
        device: &mut nvn::Device,
        call: &Call<'_>,
        object: u64,
        address: u64,
        count: u64,
    ) -> Result<bool, BootFault> {
        let target = self.get(object)?.clone();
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
                let Some(p) = self.entries.get(&backing).filter(|p| {
                    p.flags & PHYSICAL != 0 && p.native.is_some() && fit(src, size, p.size).is_ok()
                }) else {
                    return Ok(false);
                };
                Some(p.clone())
            };
            plans.push((target.address + dst, size, source, src));
        }
        // Each page is a stable mapping witness. An unrelated remap never
        // replaces receipts for the untouched pages of a formerly larger run.
        for (start, size, source, src) in plans {
            for offset in (0..size).step_by(PAGE as usize) {
                let va = start + offset;
                let at = src + offset;
                if let Some((old, old_at)) = self.pages.get(&va) {
                    if source
                        .as_ref()
                        .is_some_and(|p| p.serial == old.serial && at == *old_at)
                    {
                        continue;
                    }
                    device.unmap(va).map_err(fault)?;
                    self.pages.remove(&va);
                }
                if let Some(p) = &source {
                    device
                        .map(va, p.native.as_ref().unwrap(), at, PAGE)
                        .map_err(fault)?;
                    self.pages.insert(va, (p.clone(), at));
                }
                self.descriptor_map_revision = add(self.descriptor_map_revision, 1)?;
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

    pub(in crate::graphics) fn pool_cpu_range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<Option<u64>, BootFault> {
        let p = self.pools.get(object)?;
        fit(offset, size, p.size)?;
        Ok(p.cpu().map(|a| a + offset))
    }

    pub(in crate::graphics) fn buffer_range(
        &self,
        address: u64,
        size: u64,
    ) -> Result<BufferRange, BootFault> {
        if size != 0 {
            self.pools.lookup(address, size)?;
        }
        Ok(BufferRange { address, size })
    }
}
