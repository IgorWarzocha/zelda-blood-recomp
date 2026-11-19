use super::*;

#[derive(Clone, Copy)]
pub(super) struct Request {
    pub physical_pool: u64,
    pub physical_offset: u64,
    pub virtual_offset: u64,
    pub size: u64,
}

/// The original start is unambiguous and the whole logical range is in bounds.
/// Physical coverage is unresolved; this loan cannot outlive its catalogue read.
#[derive(Clone, Copy)]
pub(in crate::native) struct ResolvedRange<'a> {
    catalog: &'a Pools,
    object: u64,
    pool: &'a Pool,
    start: u64,
    end: u64,
    unique_until: u64,
}

impl ResolvedRange<'_> {
    fn at(self, address: u64, size: u64) -> Result<Self, Error> {
        bounds(address - self.pool.info.base, size, self.pool.info.size)?;
        Ok(Self {
            start: address,
            end: address.checked_add(size).ok_or(Error::Argument)?,
            ..self
        })
    }

    pub(in crate::native) fn info(&self) -> PoolInfo {
        self.pool.info
    }

    pub(in crate::native) fn start(&self) -> u64 {
        self.start
    }

    pub(in crate::native) fn end(&self) -> u64 {
        self.end
    }

    /// A logical union adds no holes; physical discontinuities still split it.
    pub(in crate::native) fn merge(&mut self, next: &Self) -> bool {
        if !std::ptr::eq(self.catalog, next.catalog)
            || !std::ptr::eq(self.pool, next.pool)
            || next.start > self.end
            || self.start > next.end
        {
            return false;
        }
        self.start = self.start.min(next.start);
        self.end = self.end.max(next.end);
        true
    }

    /// The entire logical range fits in one backing extent.
    pub(in crate::native) fn single_span(&self) -> Option<Span> {
        let size = self.end - self.start;
        self.catalog
            .span_at(
                self.object,
                self.pool,
                self.start - self.pool.info.base,
                size,
            )
            .filter(|span| span.size == size && size != 0)
    }

    fn walk(&self, mut visit: impl FnMut(Span)) -> bool {
        let mut offset = self.start - self.pool.info.base;
        let mut left = self.end - self.start;
        while left != 0 {
            let Some(span) = self.catalog.span_at(self.object, self.pool, offset, left) else {
                return false;
            };
            offset += span.size;
            left -= span.size;
            visit(span);
        }
        true
    }

    pub(in crate::native) fn fully_mapped(&self) -> bool {
        self.walk(|_| {})
    }

    pub(in crate::native) fn spans(&self) -> Result<Vec<Span>, Error> {
        let mut spans: Vec<Span> = Vec::new();
        let complete = self.walk(|span| {
            if let Some(last) = spans
                .last_mut()
                .filter(|last| last.serial == span.serial && last.offset + last.size == span.offset)
            {
                last.size += span.size;
            } else {
                spans.push(span);
            }
        });
        complete
            .then_some(spans)
            .ok_or_else(|| missing(self.start, self.end - self.start))
    }
}

/// Reuse one exact logical owner only within this immutable catalogue loan.
pub(in crate::native) struct RangeCursor<'a> {
    catalog: &'a Pools,
    previous: Option<ResolvedRange<'a>>,
}

impl<'a> RangeCursor<'a> {
    pub(in crate::native) fn new(catalog: &'a Pools) -> Self {
        Self {
            catalog,
            previous: None,
        }
    }

    pub(in crate::native) fn resolve(
        &mut self,
        address: u64,
        size: u64,
    ) -> Result<ResolvedRange<'a>, Error> {
        if let Some(previous) = self.previous
            && address >= previous.start
            && address < previous.unique_until
            && let Ok(range) = previous.at(address, size)
        {
            self.previous = Some(range);
            return Ok(range);
        }
        // A decreasing start, competing allocation, pool end or bounds failure
        // retains the ordinary exact lookup and original error path.
        self.previous = None;
        let range = self.catalog.resolve_range(address, size)?;
        self.previous = Some(range);
        Ok(range)
    }
}

impl Pools {
    pub(in crate::native) fn contiguous(&self, address: u64) -> Result<Span, Error> {
        self.contiguous_with_pool(address)?
            .1
            .ok_or_else(|| missing(address, 1))
    }

    pub(super) fn probe_contiguous(&self, address: u64) -> Result<Option<Span>, Error> {
        let Some((object, pool, _)) = self.find_owner_optional(address)? else {
            return Ok(None);
        };
        self.first_extent(address, object, pool)
            .map(Some)
            .ok_or_else(|| missing(address, 1))
    }

    /// One catalogue observation retains the original virtual allocation even
    /// when its first backing extent is missing. The optional span is no proof
    /// that the remainder of an arbitrary consumer range is mapped.
    pub(in crate::native) fn contiguous_with_pool(
        &self,
        address: u64,
    ) -> Result<(PoolInfo, Option<Span>), Error> {
        let (object, pool, _) = self.find_owner(address)?;
        Ok((pool.info, self.first_extent(address, object, pool)))
    }

    fn first_extent(&self, address: u64, object: u64, pool: &Pool) -> Option<Span> {
        let offset = address - pool.info.base;
        // Extents are already maximal linear runs. Keep the original catalogue
        // resolution through the physical serial check, without a second lookup
        // and a temporary one-element span vector.
        self.span_at(object, pool, offset, pool.info.size - offset)
    }

    fn span_at(&self, object: u64, pool: &Pool, offset: u64, size: u64) -> Option<Span> {
        let (source_object, source, storage_offset, count) = match &pool.storage {
            Storage::Virtual(extents) => {
                let (start, mapping) = extents.at(offset)?;
                let source = self
                    .entries
                    .get(&mapping.pool)
                    .filter(|p| p.info.serial == mapping.serial)?;
                let within = offset - start;
                (
                    mapping.pool,
                    source,
                    mapping.offset + within,
                    size.min(mapping.size - within),
                )
            }
            _ => (object, pool, offset, size),
        };
        Some(Span {
            serial: source.info.serial,
            pool: source_object,
            offset: storage_offset,
            size: count,
            storage_size: source.info.size,
            cpu_address: match source.storage {
                Storage::Guest(base) => Some(base + storage_offset),
                _ => None,
            },
        })
    }

    pub(super) fn map(&mut self, object: u64, requests: &[Request]) -> Result<(), Error> {
        let target = self.entries.get(&object).ok_or(Error::Object(object))?;
        if !matches!(target.storage, Storage::Virtual(_)) {
            return Err(Error::Argument);
        }
        let generation = self.generation.checked_add(1).ok_or(Error::Argument)?;
        // Validate the entire batch, including sources, before changing one
        // page. Overlapping valid requests are applied in guest order.
        for request in requests {
            if request.size == 0
                || request.physical_offset > i64::MAX as u64
                || request.virtual_offset > i64::MAX as u64
                || (request.physical_offset | request.virtual_offset | request.size) % PAGE != 0
            {
                return Err(Error::Argument);
            }
            bounds(request.virtual_offset, request.size, target.info.size)?;
            if request.physical_pool != 0 {
                let source = self
                    .entries
                    .get(&request.physical_pool)
                    .ok_or(Error::Object(request.physical_pool))?;
                if !matches!(source.storage, Storage::Physical(_)) {
                    return Err(Error::Argument);
                }
                bounds(request.physical_offset, request.size, source.info.size)?;
            }
        }
        let mut extents = match &target.storage {
            Storage::Virtual(extents) => extents.clone(),
            _ => unreachable!(),
        };
        for request in requests {
            let serial = if request.physical_pool == 0 {
                0
            } else {
                self.entries[&request.physical_pool].info.serial
            };
            extents.replace(
                request.virtual_offset,
                request.size,
                (request.physical_pool != 0).then_some(extents::Mapping {
                    pool: request.physical_pool,
                    serial,
                    offset: request.physical_offset,
                    size: request.size,
                }),
            );
        }
        self.invalidate_mapping_readers();
        let target = self.entries.get_mut(&object).unwrap();
        target.storage = Storage::Virtual(extents);
        target.info.generation = generation;
        for request in requests {
            self.mapping_changes.write(
                target
                    .info
                    .base
                    .checked_add(request.virtual_offset)
                    .ok_or(Error::Argument)?,
                request.size,
                generation,
            )?;
        }
        self.generation = generation;
        Ok(())
    }

    pub(in crate::native) fn spans(&self, address: u64, size: u64) -> Result<Vec<Span>, Error> {
        self.spans_with_pool(address, size).map(|(_, spans)| spans)
    }

    pub(in crate::native) fn spans_with_pool(
        &self,
        address: u64,
        size: u64,
    ) -> Result<(PoolInfo, Vec<Span>), Error> {
        let range = self.resolve_range(address, size)?;
        range.spans().map(|spans| (range.info(), spans))
    }

    pub(in crate::native) fn resolve_range(
        &self,
        address: u64,
        size: u64,
    ) -> Result<ResolvedRange<'_>, Error> {
        self.probe_range(address, size)?
            .ok_or_else(|| self.describe_missing(address))
    }

    pub(in crate::native) fn probe_range(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Option<ResolvedRange<'_>>, Error> {
        let Some((object, pool, unique_until)) = self.find_owner_optional(address)? else {
            return Ok(None);
        };
        let info = pool.info;
        bounds(address - info.base, size, info.size)?;
        Ok(Some(ResolvedRange {
            catalog: self,
            object,
            pool,
            start: address,
            end: address.checked_add(size).ok_or(Error::Argument)?,
            unique_until,
        }))
    }
}
