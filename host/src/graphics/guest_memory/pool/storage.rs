use super::*;

impl Index {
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
