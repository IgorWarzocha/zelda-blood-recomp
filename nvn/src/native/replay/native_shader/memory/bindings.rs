//! Bind the exact union of proven windows, retaining permissions and mappings.
use super::*;
use crate::native::virtual_pool::{RangeCursor, ResolvedRange, Span};

#[derive(Clone)]
pub(super) struct Binding {
    pub range: Range,
    pub access: u32,
    logical: (u64, u64),
    pub physical: Span,
    pub mapping: u64,
    pub start_checked: bool,
}

struct Candidate<'a> {
    range: ResolvedRange<'a>,
    access: u32,
}

impl Binding {
    pub(super) fn same_tape_read(&self, other: &Self) -> bool {
        self.access == other.access && self.same_geometry(other)
    }

    fn same_geometry(&self, other: &Self) -> bool {
        self.range.address == other.range.address
            && self.range.size == other.range.size
            && self.logical == other.logical
            && self.mapping == other.mapping
            && self.physical.serial == other.physical.serial
            && self.physical.pool == other.physical.pool
            && self.physical.storage_size == other.physical.storage_size
            && self.physical.offset == other.physical.offset
            && self.physical.cpu_address == other.physical.cpu_address
    }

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
    failures: &crate::native::asynchronous::StorageFailures,
    ranges: Vec<(Range, u32)>,
) -> Result<(Vec<Binding>, u64, u64), Error> {
    Ok(with_prepared(runtime, failures, ranges, Vec::new(), None)?.unwrap())
}

pub(super) fn with_prepared(
    runtime: &Runtime,
    failures: &crate::native::asynchronous::StorageFailures,
    mut ranges: Vec<(Range, u32)>,
    mut mapped: Vec<Binding>,
    expected_mapping: Option<u64>,
) -> Result<Option<(Vec<Binding>, u64, u64)>, Error> {
    ranges.retain(|(range, _)| {
        range.address != 0 && range.size != 0 && !failures.unavailable(*range)
    });
    let (parts, mapping) = {
        // Every original start keeps its ambiguity and complete logical-bounds
        // check. The loans and their unions stay inside this catalogue read.
        let catalog = runtime.pool_catalog()?;
        if expected_mapping.is_some_and(|expected| expected != catalog.mapping_generation()) {
            return Ok(None);
        }
        let mut cursor = RangeCursor::new(&catalog);
        let mut candidates = Vec::with_capacity(ranges.len());
        for (range, access) in ranges {
            let resolved = cursor
                .resolve(range.address, range.size)
                .map_err(|error| mapping_error(error, range.address, range.size));
            let range = match resolved {
                Ok(range) => range,
                Err(error) if unavailable_memory(&error) => continue,
                Err(error) => return Err(error),
            };
            candidates.push(Candidate { range, access });
        }
        candidates.sort_unstable_by_key(|candidate| {
            let info = candidate.range.info();
            (
                candidate.access,
                info.serial,
                info.generation,
                candidate.range.start(),
                candidate.range.end(),
            )
        });
        let mapping = catalog.mapping_generation();
        (map_unions(&candidates, mapping, &mut mapped)?, mapping)
    };
    // Exact duplicate intervals may arrive from separate static/dynamic runs.
    // Their complete logical and physical identities were proved in this same
    // catalogue generation. Union permissions only for identical geometry.
    if expected_mapping.is_some() {
        mapped.sort_unstable_by_key(|binding| {
            (
                binding.range.address,
                binding.range.size,
                binding.logical,
                binding.physical.serial,
                binding.physical.pool,
                binding.physical.offset,
            )
        });
        mapped.dedup_by(|next, previous| {
            if previous.same_geometry(next) {
                previous.access |= next.access;
                previous.start_checked |= next.start_checked;
                true
            } else {
                false
            }
        });
    }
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
    let mut kept = 0;
    for read in 0..mapped.len() {
        // The kept prefix is the ordinary merge result so far. Swapping a
        // rejected slot never changes the still-unread sorted suffix.
        let merged = {
            let (prefix, unread) = mapped.split_at_mut(read);
            kept != 0 && prefix[kept - 1].merge(&unread[0])?
        };
        if !merged {
            mapped.swap(kept, read);
            kept += 1;
        }
    }
    mapped.truncate(kept);
    // Retain ordinary guest-address preparation order across independent
    // owners; only identical-permission overlapping windows were combined.
    mapped.sort_unstable_by_key(|binding| {
        (binding.range.address, binding.range.size, binding.access)
    });
    Ok(Some((mapped, parts, mapping)))
}

fn map_unions(
    candidates: &[Candidate<'_>],
    generation: u64,
    mapped: &mut Vec<Binding>,
) -> Result<u64, Error> {
    let mut parts = 0u64;
    let mut first = 0;
    while let Some(candidate) = candidates.get(first) {
        let access = candidate.access;
        let mut union = candidate.range;
        let mut end = first + 1;
        while let Some(next) = candidates.get(end)
            && next.access == access
            && union.merge(&next.range)
        {
            end += 1;
        }
        let group = &candidates[first..end];
        match union.spans() {
            Ok(spans) => {
                // Preserve the original physical-part diagnostic without
                // constructing and sorting one Span/Binding list per member.
                parts = parts.saturating_add(member_parts(group, union, &spans));
                append(mapped, union, access, spans, generation)?;
            }
            Err(error) if group.len() == 1 => {
                let error = mapping_error(error, union.start(), union.end() - union.start());
                if !unavailable_memory(&error) {
                    return Err(error);
                }
            }
            Err(_) => {
                // A missing union extent must not hide a fully mapped member.
                // Reproduce each original complete walk and its failure rule.
                for candidate in group {
                    let range = candidate.range;
                    let spans = match range.spans().map_err(|error| {
                        mapping_error(error, range.start(), range.end() - range.start())
                    }) {
                        Ok(spans) => spans,
                        Err(error) if unavailable_memory(&error) => continue,
                        Err(error) => return Err(error),
                    };
                    parts = parts.saturating_add(spans.len() as u64);
                    append(mapped, range, access, spans, generation)?;
                }
            }
        }
        first = end;
    }
    Ok(parts)
}

fn member_parts(candidates: &[Candidate<'_>], union: ResolvedRange<'_>, spans: &[Span]) -> u64 {
    if spans.len() == 1 {
        return candidates.len() as u64;
    }
    let mut guest = union.start();
    let mut parts = 0u64;
    for span in spans {
        let end = guest + span.size;
        parts = parts.saturating_add(
            candidates
                .iter()
                .filter(|candidate| candidate.range.start() < end && candidate.range.end() > guest)
                .count() as u64,
        );
        guest = end;
    }
    parts
}

fn append(
    mapped: &mut Vec<Binding>,
    range: ResolvedRange<'_>,
    access: u32,
    spans: Vec<Span>,
    generation: u64,
) -> Result<(), Error> {
    let logical = range.info();
    let mut guest = range.start();
    for physical in spans {
        mapped.push(Binding {
            range: Range {
                address: guest,
                size: physical.size,
            },
            access,
            logical: (logical.serial, logical.generation),
            physical,
            mapping: generation,
            // Union starts are original checked starts. Interior physical-run
            // starts retain ordinary resolution, even when another member
            // happened to begin at that same address.
            start_checked: guest == range.start(),
        });
        guest = guest.checked_add(physical.size).ok_or(Error::Argument)?;
    }
    Ok(())
}

fn mapping_error(error: Error, address: u64, size: u64) -> Error {
    error.context(format!("resolve GPU range {address:#x}+{size:#x}"))
}
