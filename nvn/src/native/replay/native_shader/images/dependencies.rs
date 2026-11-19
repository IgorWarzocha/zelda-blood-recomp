//! Descriptor definition reuse is not counter visibility or a null-byte proof.
use super::*;
use crate::native::virtual_pool::Span;

#[derive(Default)]
pub(super) struct Dependencies {
    pub(super) spans: Vec<Span>,
    null_slot: Option<(u64, bool)>,
    mappings: Vec<(u64, u64)>,
    definition_version: u64,
    mapping_version: u64,
}

pub(super) enum Changed {
    Definitions,
    Mappings,
}

impl Dependencies {
    pub(in crate::native::replay::native_shader) fn has_live_null(&self) -> bool {
        self.null_slot.is_some()
    }

    pub(super) fn mapping(&mut self, address: u64, size: u64) {
        // Overflowing immutable texture geometry can never become mapped.
        // Preserve its ordinary unavailable-candidate result without inventing
        // a wrapping dependency interval.
        if address.checked_add(size).is_some() {
            self.mappings.push((address, size));
        }
    }
    pub(super) fn changed(
        &self,
        runtime: &Runtime,
        definitions: bool,
        mappings: bool,
    ) -> Result<Option<Changed>, Error> {
        if definitions && runtime.descriptor_ranges_version(&self.spans)? != self.definition_version
        {
            return Ok(Some(Changed::Definitions));
        }
        if mappings
            && runtime.pool_catalog()?.mapping_version(&self.mappings)? != self.mapping_version
        {
            return Ok(Some(Changed::Mappings));
        }
        Ok(None)
    }
    pub(super) fn descriptor(
        &mut self,
        runtime: &Runtime,
        pool: DescriptorPoolRef,
        id: u32,
    ) -> Result<Option<Value>, Error> {
        let (key, span) = runtime.descriptor_slot(pool, id)?;
        self.mapping(
            pool.addr
                .value()
                .checked_add(u64::from(id) * 32)
                .ok_or(Error::Argument)?,
            32,
        );
        self.spans.push(span);
        Ok(runtime
            .descriptors
            .get(&key)
            .map(|registration| registration.value))
    }

    pub(super) fn null_empty(&mut self, runtime: &Runtime, address: u64) -> Result<bool, Error> {
        let empty = runtime.gpu_read(address, 32)?.iter().all(|&byte| byte == 0);
        self.null_slot = Some((address, empty));
        Ok(empty)
    }

    pub(super) fn validate(&self, runtime: &Runtime) -> Result<bool, Error> {
        runtime.counter_span_dependency(&self.spans)?;
        if let Some((address, empty)) = self.null_slot {
            // Both admission AND omission depend on this result. A formerly
            // nonzero unregistered slot can become a legal null without any
            // registration call or mapping change.
            if runtime.gpu_read(address, 32)?.iter().all(|&byte| byte == 0) != empty {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn finish(&mut self, runtime: &Runtime) -> Result<(), Error> {
        let cpu_base = |s: &Span| s.cpu_address.map(|a| i128::from(a) - i128::from(s.offset));
        self.spans
            .sort_unstable_by_key(|s| (s.serial, s.pool, s.storage_size, cpu_base(s), s.offset));
        let mut merged: Vec<Span> = Vec::new();
        for span in self.spans.drain(..) {
            if let Some(last) = merged.last_mut()
                && (last.serial, last.pool, last.storage_size, cpu_base(last))
                    == (span.serial, span.pool, span.storage_size, cpu_base(&span))
                && span.offset <= last.offset.saturating_add(last.size)
            {
                last.size = last
                    .size
                    .max(span.offset.saturating_add(span.size) - last.offset);
                continue;
            }
            merged.push(span);
        }
        self.spans = merged;
        self.mappings.sort_unstable();
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for (address, size) in self.mappings.drain(..) {
            if let Some((start, count)) = ranges.last_mut()
                && address <= *start + *count
            {
                *count = (*count).max(address + size - *start);
                continue;
            }
            ranges.push((address, size));
        }
        self.mappings = ranges;
        self.definition_version = runtime.descriptor_ranges_version(&self.spans)?;
        self.mapping_version = runtime.pool_catalog()?.mapping_version(&self.mappings)?;
        Ok(())
    }
}

/// Exact diagnostic content of an evicted proof; grants no current admission.
pub(super) struct Snapshot {
    spans: Box<[Span]>,
    mappings: Box<[(u64, u64)]>,
    null_slot: Option<(u64, bool)>,
    definition_version: u64,
    mapping_version: u64,
}

impl Snapshot {
    pub(super) fn matches(&self, current: &Dependencies) -> bool {
        let identity = |s: &Span| {
            (
                s.serial,
                s.pool,
                s.offset,
                s.size,
                s.storage_size,
                s.cpu_address,
            )
        };
        self.null_slot == current.null_slot
            && self.definition_version == current.definition_version
            && self.mapping_version == current.mapping_version
            && self.mappings.as_ref() == current.mappings.as_slice()
            && self.spans.len() == current.spans.len()
            && self
                .spans
                .iter()
                .zip(&current.spans)
                .all(|(a, b)| identity(a) == identity(b))
    }
}

impl Dependencies {
    pub(super) fn snapshot_bytes(&self) -> usize {
        self.spans
            .len()
            .saturating_mul(std::mem::size_of::<Span>())
            .saturating_add(
                self.mappings
                    .len()
                    .saturating_mul(std::mem::size_of::<(u64, u64)>()),
            )
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            spans: self.spans.as_slice().into(),
            mappings: self.mappings.as_slice().into(),
            null_slot: self.null_slot,
            definition_version: self.definition_version,
            mapping_version: self.mapping_version,
        }
    }
}
