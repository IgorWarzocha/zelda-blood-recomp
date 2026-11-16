//! Bind the exact union of proven windows, retaining permissions and mappings.
use super::*;
use crate::native::virtual_pool::Span;

pub(super) struct Binding {
    pub range: Range,
    pub access: u32,
    logical: (u64, u64),
    pub physical: Span,
    pub mapping: u64,
    pub start_checked: bool,
}

impl Binding {
    fn merge(&mut self, next: &Self) -> Result<bool, Error> {
        if self.access != next.access
            || self.logical != next.logical
            || self.physical.serial != next.physical.serial
            || self.physical.pool != next.physical.pool
            || self.physical.storage_size != next.physical.storage_size
        {
            return Ok(false);
        }
        let Some(delta) = next.range.address.checked_sub(self.range.address) else {
            return Ok(false);
        };
        let same_cpu = match (self.physical.cpu_address, next.physical.cpu_address) {
            (Some(first), Some(next)) => first.checked_add(delta) == Some(next),
            (None, None) => true,
            _ => false,
        };
        if delta > self.range.size
            || self.physical.offset.checked_add(delta) != Some(next.physical.offset)
            || !same_cpu
        {
            return Ok(false);
        }
        // Overlap or adjacency only: the union adds no gap and stays in this
        // exact logical mapping and affine physical owner. READ and WRITE
        // alternatives never widen one another's writer footprint here.
        self.range.size = self
            .range
            .size
            .max(delta.checked_add(next.range.size).ok_or(Error::Argument)?);
        self.physical.size = self.range.size;
        Ok(true)
    }
}

pub(super) fn coalesced(
    runtime: &Runtime,
    ranges: Vec<(Range, u32)>,
    admission: &mut Admission,
) -> Result<(Vec<Binding>, u64), Error> {
    let mut available = Vec::with_capacity(ranges.len());
    for (range, access) in ranges {
        if range.address != 0
            && range.size != 0
            && runtime.captured_storage_failure(range)?.is_none()
        {
            available.push((range, access));
        }
    }
    let mut mapped = Vec::new();
    {
        // Preserve each candidate's original failure and complete mapping
        // check before merging. Resolve identity and spans under the same lock.
        let catalog = runtime.pool_catalog()?;
        for (range, access) in available {
            let mapping = admission
                .mappings
                .resolve(&catalog, range)
                .map_err(|error| {
                    error.context(format!(
                        "resolve GPU range {:#x}+{:#x}",
                        range.address, range.size,
                    ))
                });
            let (logical, mapping) = match mapping {
                Ok(mapping) => mapping,
                Err(error) if unavailable_memory(&error) => continue,
                Err(error) => return Err(error),
            };
            let mut guest = range.address;
            for physical in mapping {
                mapped.push(Binding {
                    range: Range {
                        address: guest,
                        size: physical.size,
                    },
                    access,
                    logical,
                    physical,
                    mapping: catalog.mapping_generation(),
                    // spans_with_pool checks ambiguity at the original start,
                    // not at later physical-run starts inside a virtual view.
                    start_checked: guest == range.address,
                });
                guest = guest.checked_add(physical.size).ok_or(Error::Argument)?;
            }
        }
    }
    let parts = mapped.len() as u64;
    mapped.sort_unstable_by_key(|binding| {
        (
            binding.access,
            binding.logical,
            binding.physical.serial,
            binding.physical.pool,
            binding.range.address,
            binding.physical.offset,
        )
    });
    let mut bindings: Vec<Binding> = Vec::with_capacity(mapped.len());
    for binding in mapped {
        if let Some(previous) = bindings.last_mut()
            && previous.merge(&binding)?
        {
            continue;
        }
        bindings.push(binding);
    }
    // Retain ordinary guest-address preparation order across independent
    // owners; only identical-permission overlapping windows were combined.
    bindings.sort_unstable_by_key(|binding| {
        (binding.range.address, binding.range.size, binding.access)
    });
    Ok((bindings, parts))
}
