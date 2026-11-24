use super::*;
use std::ops::Range;

impl Pool {
    pub fn physical_range(&self) -> Option<Range<u64>> {
        let span = self.native.as_ref()?.slice(0, self.size).ok()?;
        let start = span.address();
        Some(start..start + self.size)
    }
}

impl Index {
    /// Join a sealed native projection to the original live SDK incarnation.
    /// The native Mapping owns the affine projection, not this lookup.
    pub fn cpu_projection_owner(&self, access: &nvn::CpuAccess) -> Result<Arc<Pool>, BootFault> {
        let owner = self
            .addresses
            .range(..=access.address)
            .next_back()
            .map(|(_, p)| p);
        owner
            .filter(|pool| {
                pool.serial == access.pool
                    && pool.is_live()
                    && pool.source == Some(pool.address)
                    && access.address >= pool.address
                    && access.address - pool.address <= pool.size
                    && access.size <= pool.size - (access.address - pool.address)
            })
            .cloned()
            .ok_or_else(|| fault(("retired native CPU projection", access.pool)))
    }

    /// Keep mapped physical pieces. An incomplete or non-affine
    /// texture can still collide with a raw consumer of any of these bytes.
    pub fn device_backings(&self, pool: &Arc<Pool>, start: u64, size: u64) -> Vec<StorageSpan> {
        if !pool.is_virtual() {
            return self
                .contiguous_storage(pool, start, size)
                .filter(|span| span.pool.native.is_some())
                .into_iter()
                .collect();
        }
        let end = start + size;
        let mut spans: Vec<StorageSpan> = Vec::new();
        let mut next = start;
        for (&va, (backing, offset)) in self.pages.range((start & !(PAGE - 1))..end) {
            let begin = va.max(start);
            let stop = end.min(va + PAGE);
            let offset = offset + begin - va;
            if let Some(last) = spans.last_mut()
                && next == begin
                && last.pool.serial == backing.serial
                && last.offset + last.bytes == offset
            {
                last.bytes += stop - begin;
            } else {
                spans.push(StorageSpan {
                    pool: backing.clone(),
                    offset,
                    bytes: stop - begin,
                });
            }
            next = stop;
        }
        spans
    }

    /// The texture owner already proved the logical allocation interval.
    /// This lookup proves the distinct fact that it is one affine physical span.
    pub fn contiguous_storage(
        &self,
        pool: &Arc<Pool>,
        start: u64,
        size: u64,
    ) -> Option<StorageSpan> {
        if !pool.is_virtual() {
            return Some(StorageSpan {
                pool: pool.clone(),
                offset: start - pool.address,
                bytes: size,
            });
        }
        let first = start & !(PAGE - 1);
        let end = start + size;
        let (backing, base) = self.pages.get(&first)?;
        let mut next = first;
        for (&va, (owner, offset)) in self.pages.range(first..end) {
            if va != next || owner.serial != backing.serial || *offset != base + va - first {
                return None;
            }
            next += PAGE;
        }
        (next >= end).then(|| StorageSpan {
            pool: backing.clone(),
            offset: base + start - first,
            bytes: size,
        })
    }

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

    /// Native validation establishes complete mappings, including virtual
    /// aliases. Coherency only selects independently CPU-backed intersections.
    pub fn cpu_aliases(
        &self,
        start: u64,
        end: u64,
        mut visit: impl FnMut(&Arc<Pool>, u64, u64, u64),
    ) {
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
                for &va in self.cpu_pages.range((lo & !(PAGE - 1))..hi) {
                    let (backing, offset) = &self.pages[&va];
                    let start = lo.max(va);
                    let end = hi.min(va + PAGE);
                    let cpu = backing.source.unwrap() + offset + start - va;
                    visit(backing, start, end, cpu);
                }
            } else if pool.source.is_some() && pool.directly_mapped {
                visit(pool, lo, hi, lo);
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
}

impl Pools {
    pub fn descriptor_map_revision(&self) -> u64 {
        self.descriptor_map.number()
    }
}
