use super::*;

#[derive(Clone, Copy)]
pub(super) struct Request {
    pub physical_pool: u64,
    pub physical_offset: u64,
    pub virtual_offset: u64,
    pub size: u64,
}

impl Pools {
    pub(in crate::native) fn contiguous(&self, address: u64) -> Result<Span, Error> {
        let (object, info) = self.find(address)?;
        let offset = address - info.base;
        // Extents are already maximal linear runs. Keep the original catalogue
        // resolution through the physical serial check, without a second lookup
        // and a temporary one-element span vector.
        self.span_at(object, &self.entries[&object], offset, info.size - offset)
            .ok_or_else(|| missing(address, 1))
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
        let (object, info) = self.find(address)?;
        bounds(address - info.base, size, info.size)?;
        let mut offset = address - info.base;
        let mut left = size;
        let pool = &self.entries[&object];
        let mut spans: Vec<Span> = Vec::new();
        while left != 0 {
            let span = self
                .span_at(object, pool, offset, left)
                .ok_or_else(|| missing(address, size))?;
            if let Some(last) = spans
                .last_mut()
                .filter(|last| last.serial == span.serial && last.offset + last.size == span.offset)
            {
                last.size += span.size;
            } else {
                spans.push(span);
            }
            offset += span.size;
            left -= span.size;
        }
        Ok((info, spans))
    }
}
