//! Catalogue-owned CPU intervals, rebuilt only when storage identities change.
use super::*;
use crate::native::DeviceSession;
use crate::native::Runtime;

impl Pools {
    fn cpu_candidates(&self, address: u64, size: u64) -> Result<Vec<u64>, Error> {
        let end = address.checked_add(size).ok_or(Error::Argument)?;
        let mut index = self
            .cpu_ranges
            .partition_point(|range| range.base < end || size == 0 && range.base == end);
        let mut objects = Vec::new();
        while index != 0 {
            index -= 1;
            let range = &self.cpu_ranges[index];
            if range.prefix_end < address || size != 0 && range.prefix_end == address {
                break;
            }
            if range.end > address || size == 0 && range.end == address {
                objects.push(range.object);
            }
        }
        // The old catalogue traversal was in object order. Keep that order for
        // callers retaining several wrappers of the same physical CPU bytes.
        objects.sort_unstable();
        Ok(objects)
    }
}

impl DeviceSession {
    /// CPU imports may overlap even when they have distinct backing serials.
    /// Resolve the source and all wrappers under the same catalogue read lock.
    pub(in crate::native) fn gpu_write_alias_spans(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<Vec<Span>, Error> {
        let catalog = self.pool_catalog()?;
        let span = catalog.storage_span(serial, offset, size)?;
        let Some(base) = span.cpu_address else {
            return Ok(vec![span]);
        };
        let end = base.checked_add(size).ok_or(Error::Argument)?;
        let mut spans = Vec::new();
        for object in catalog.cpu_candidates(base, size)? {
            let pool = &catalog.entries[&object];
            let Storage::Guest(other) = pool.storage else {
                continue;
            };
            let lo = base.max(other);
            let hi = end.min(other + pool.info.size);
            if lo < hi {
                spans.push(Span {
                    serial: pool.info.serial,
                    pool: object,
                    offset: lo - other,
                    size: hi - lo,
                    storage_size: pool.info.size,
                    cpu_address: Some(lo),
                });
            }
        }
        Ok(spans)
    }

    pub(in crate::native) fn gpu_cpu_word_spans(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Vec<Span>, Error> {
        let Some(end) = address.checked_add(size) else {
            return Ok(Vec::new());
        };
        let catalog = self.pool_catalog()?;
        let mut spans = Vec::new();
        for object in catalog.cpu_candidates(address, size)? {
            let pool = catalog.entries[&object].info;
            if let Some(base) = pool.cpu_base
                && address >= base
                && end <= base + pool.size
            {
                spans.push(catalog.storage_span(pool.serial, address - base, size)?);
            }
        }
        Ok(spans)
    }
}
impl Runtime {
    /// Classification includes CPU-only wrappers and partial overlap. A failed
    /// catalogue query conservatively retains the ordinary visibility boundary.
    pub(in crate::native) fn cpu_pool_overlap(&self, address: u64, size: u64) -> bool {
        if size == 0 {
            return false;
        }
        self.pool_catalog().map_or(true, |catalog| {
            catalog
                .cpu_candidates(address, size)
                .map_or(true, |objects| {
                    objects
                        .into_iter()
                        .any(|object| catalog.entries[&object].info.cpu_base.is_some())
                })
        })
    }
}
