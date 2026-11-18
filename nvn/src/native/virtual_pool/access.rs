use super::super::Runtime;
use super::*;
mod delta;
mod read;

struct PublicationObservation<'a> {
    original: Option<&'a ::memory::CpuWriteStamp>,
    previous_gpu: &'a [u8],
    after: Option<::memory::CpuWriteStamp>,
}

impl PublicationObservation<'_> {
    fn finish(&mut self, memory: &mut ::memory::AddressSpace, spans: &[Span]) -> Result<(), Error> {
        if let [span] = spans
            && let Some(base) = span.cpu_address
        {
            self.after = Some(
                memory
                    .cpu_write_stamp(::memory::GuestAddr::new(base), span.size)
                    .map_err(|_| Error::Argument)?
                    .ok_or_else(|| {
                        Error::Unsupported(
                            "inherited canonical publication lost native CPU observation".into(),
                        )
                    })?,
            );
        }
        Ok(())
    }
}

impl Runtime {
    pub(in crate::native) fn pool_catalog(
        &self,
    ) -> Result<std::sync::RwLockReadGuard<'_, Pools>, Error> {
        self.virtual_pools
            .read()
            .map_err(|_| Error::Unsupported("pool catalog poisoned".into()))
    }
    pub(in crate::native) fn pool_catalog_mut(
        &self,
    ) -> Result<std::sync::RwLockWriteGuard<'_, Pools>, Error> {
        self.virtual_pools
            .write()
            .map_err(|_| Error::Unsupported("pool catalog poisoned".into()))
    }
    pub(in crate::native) fn gpu_contiguous(&self, address: u64) -> Result<Span, Error> {
        self.pool_catalog()?
            .contiguous(address)
            .map_err(|error| error.context(format!("resolve unsized GPU buffer at {address:#x}")))
    }

    /// Only an absent logical pool is optional; an ambiguous owner or missing
    /// physical extent still fails the same checks as ordinary resolution.
    pub(in crate::native) fn probe_gpu_contiguous(
        &self,
        address: u64,
    ) -> Result<Option<Span>, Error> {
        self.pool_catalog()?.probe_contiguous(address)
    }

    pub(in crate::native) fn pool_info(&self, object: u64) -> Result<PoolInfo, Error> {
        self.pool_catalog()?.info(object)
    }

    pub(in crate::native) fn gpu_pool(&self, address: u64) -> Result<PoolInfo, Error> {
        self.pool_catalog()?.find(address).map(|(_, info)| info)
    }

    pub(in crate::native) fn probe_gpu_pool(
        &self,
        address: u64,
    ) -> Result<Option<PoolInfo>, Error> {
        self.pool_catalog()?
            .find_optional(address)
            .map(|pool| pool.map(|(_, info)| info))
    }

    pub(in crate::native) fn gpu_spans(&self, address: u64, size: u64) -> Result<Vec<Span>, Error> {
        self.pool_catalog()?
            .spans(address, size)
            .map_err(|error| error.context(format!("resolve GPU range {address:#x}+{size:#x}")))
    }

    pub(in crate::native) fn gpu_read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        self.counter_address_dependency(address, size as u64)?;
        self.gpu_access(address, size, None, None)
            .map_err(|error| error.context(format!("GPU read {address:#x}+{size:#x}")))
    }

    pub(in crate::native) fn gpu_write(&self, address: u64, bytes: &[u8]) -> Result<(), Error> {
        self.counter_address_dependency(address, bytes.len() as u64)?;
        self.gpu_access(address, bytes.len(), None, Some(bytes))
            .map(|_| ())
            .map_err(|error| error.context(format!("GPU write {address:#x}+{:#x}", bytes.len())))
    }

    pub(in crate::native) fn gpu_write_if_unchanged(
        &self,
        address: u64,
        expected: &[u8],
        bytes: &[u8],
    ) -> Result<(), Error> {
        if expected.len() != bytes.len() {
            return Err(Error::Argument);
        }
        self.gpu_access(address, bytes.len(), Some(expected), Some(bytes))
            .map(|_| ())
    }

    /// Atomically compare and replace only declared GPU texel bytes. Independent
    /// CPU mips/layers/padding are neither compared nor written back.
    pub(in crate::native) fn gpu_write_ranges_if_unchanged(
        &self,
        address: u64,
        expected: &[u8],
        bytes: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Error> {
        if expected.len() != bytes.len() {
            return Err(Error::Argument);
        }
        let spans = self.gpu_spans(address, bytes.len() as u64)?;
        self.storage_access_ranges(
            address,
            bytes.len(),
            &spans,
            Some(expected),
            Some(bytes),
            Some(ranges),
            None,
        )
        .map(|_| ())
    }

    pub(in crate::native) fn gpu_write_inherited_ranges(
        &self,
        address: u64,
        expected: &[u8],
        previous_gpu: &[u8],
        bytes: &[u8],
        ranges: &[std::ops::Range<usize>],
        original_proof: Option<&::memory::CpuWriteStamp>,
    ) -> Result<Option<::memory::CpuWriteStamp>, Error> {
        let spans = self.gpu_spans(address, bytes.len() as u64)?;
        let [span] = spans.as_slice() else {
            return Err(Error::Argument.context("inherited canonical backing split"));
        };
        if expected.len() != bytes.len()
            || previous_gpu.len() != bytes.len()
            || span.cpu_address.is_some() && original_proof.is_none()
        {
            return Err(Error::Argument.context("inherited canonical extent/CPU proof"));
        }
        let mut observation = PublicationObservation {
            original: original_proof,
            previous_gpu,
            after: None,
        };
        self.storage_access_ranges(
            address,
            bytes.len(),
            &spans,
            Some(expected),
            Some(bytes),
            Some(ranges),
            Some(&mut observation),
        )?;
        Ok(observation.after)
    }

    /// Read a selected batch of immutable input fragments at one dependency
    /// boundary. Catalogue resolution and canonical access remain authoritative.
    pub(in crate::native) fn gpu_storage_read_parts(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<u8>, Error> {
        let spans = {
            let catalog = self.pool_catalog()?;
            ranges
                .iter()
                .map(|&(offset, size)| catalog.storage_span(serial, offset, size))
                .collect::<Result<Vec<_>, _>>()?
        };
        let size = ranges.iter().try_fold(0usize, |total, &(_, size)| {
            total
                .checked_add(usize::try_from(size).map_err(|_| Error::Argument)?)
                .ok_or(Error::Argument)
        })?;
        self.counter_span_dependency(&spans)?;
        self.storage_access(
            spans.first().map_or(0, |span| span.offset),
            size,
            &spans,
            None,
            None,
        )
    }

    fn gpu_access(
        &self,
        address: u64,
        size: usize,
        expected: Option<&[u8]>,
        data: Option<&[u8]>,
    ) -> Result<Vec<u8>, Error> {
        let spans = self.gpu_spans(address, size as u64)?;
        self.storage_access(address, size, &spans, expected, data)
    }

    fn storage_access(
        &self,
        address: u64,
        size: usize,
        spans: &[Span],
        expected: Option<&[u8]>,
        data: Option<&[u8]>,
    ) -> Result<Vec<u8>, Error> {
        self.storage_access_ranges(address, size, spans, expected, data, None, None)
    }

    fn storage_access_ranges(
        &self,
        address: u64,
        size: usize,
        spans: &[Span],
        expected: Option<&[u8]>,
        data: Option<&[u8]>,
        ranges: Option<&[std::ops::Range<usize>]>,
        mut observation: Option<&mut PublicationObservation<'_>>,
    ) -> Result<Vec<u8>, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "canonical-access",
            "validate-and-lock",
        );
        timing.resource(spans.first().map_or(0, |span| span.serial), size as u64);
        if expected.is_some_and(|b| b.len() != size) || data.is_some_and(|b| b.len() != size) {
            return Err(Error::Argument);
        }
        if let Some(ranges) = ranges {
            let mut previous = 0;
            for range in ranges {
                if range.start < previous || range.start >= range.end || range.end > size {
                    return Err(Error::Argument);
                }
                previous = range.end;
            }
        }
        // Plan immutable GPU deltas before taking canonical memory ownership.
        // Unchanged inherited ranges need neither a current read nor a store.
        let changed = observation
            .as_ref()
            .map(|observation| {
                delta::changed_ranges(
                    observation.previous_gpu,
                    data.ok_or(Error::Argument)?,
                    ranges.ok_or(Error::Argument)?,
                )
            })
            .transpose()?;
        let selected = changed.as_deref().or(ranges);
        if data.is_some() && !self.canonical_completion {
            // CPU transfers and eager image/buffer writebacks mutate these
            // exact canonical spans under AddressSpace, not their whole pools.
            self.pending_gpu_spans(spans)?;
        }
        // Resolve every page and acquire every backing before reading/writing.
        // An unmapped suffix must not leave a successfully modified prefix.
        let mut backing = BTreeMap::new();
        for span in spans {
            if span.cpu_address.is_none() && !backing.contains_key(&span.serial) {
                let catalog = self.pool_catalog()?;
                let pool = catalog.entries.get(&span.pool).ok_or(Error::Argument)?;
                let Storage::Physical(bytes) = &pool.storage else {
                    return Err(Error::Argument);
                };
                backing.insert(span.serial, bytes.clone());
            }
        }
        let mut physical = BTreeMap::new();
        for (serial, bytes) in &backing {
            physical.insert(
                *serial,
                bytes.lock().map_err(|_| missing(address, size as u64))?,
            );
        }
        let mut memory = self
            .memory
            .lock()
            .map_err(|_| missing(address, size as u64))?;
        if let Some(proof) = observation
            .as_ref()
            .and_then(|observation| observation.original)
            && !memory
                .cpu_write_unchanged(proof)
                .map_err(|_| Error::Argument)?
        {
            return Err(Error::ConcurrentWrite { address, size }
                .context("inherited canonical producer original CPU ownership proof"));
        }
        for span in spans {
            if let Some(base) = span.cpu_address {
                if !memory.readable(::memory::GuestAddr::new(base), span.size)
                    || data.is_some() && !memory.writable(::memory::GuestAddr::new(base), span.size)
                {
                    return Err(missing(base, span.size));
                }
            }
        }
        if changed.as_ref().is_some_and(Vec::is_empty) {
            // The original CPU proof and complete backing were still checked.
            // No inherited GPU delta can consume or overwrite canonical bytes.
            timing.advance("unchanged-inherited-proof");
            observation
                .as_deref_mut()
                .ok_or(Error::Argument)?
                .finish(&mut memory, spans)?;
            return Ok(Vec::new());
        }
        if data.is_none() && expected.is_none() && observation.is_none() && ranges.is_none() {
            // All backing and permission checks above still precede capture.
            // A failed span drops private output; no partial read escapes.
            timing.advance("canonical-read");
            let current = read::whole(address, size, spans, &memory, &physical)?;
            timing.advance("canonical-compare");
            return Ok(current);
        }
        // Plain stores consume no old value. Masked publication only needs
        // current bytes between its first and last declared texels. Keep one
        // contiguous read per backing span, not a syscall per tiled byte run.
        // The private comparison workspace keeps allocation-relative indices;
        // unobserved holes are neither returned to a reader nor stored.
        let needs_current = data.is_none() || expected.is_some() || observation.is_some();
        let mut current = if needs_current {
            vec![0; size]
        } else {
            Vec::new()
        };
        let read_range = match (needs_current, selected) {
            (false, _) => 0..0,
            (true, None) => 0..size,
            (true, Some(ranges)) => ranges
                .first()
                .zip(ranges.last())
                .map_or(0..0, |(first, last)| first.start..last.end),
        };
        timing.advance("canonical-read");
        let mut at = 0;
        for span in spans {
            let length = usize::try_from(span.size).map_err(|_| Error::Argument)?;
            let lo = read_range.start.max(at);
            let hi = read_range.end.min(at + length);
            if lo < hi {
                if let Some(base) = span.cpu_address {
                    let base = base.checked_add((lo - at) as u64).ok_or(Error::Argument)?;
                    memory
                        .canonical_read(::memory::GuestAddr::new(base), &mut current[lo..hi])
                        .map_err(|_| missing(base, (hi - lo) as u64))?;
                } else {
                    let start =
                        usize::try_from(span.offset).map_err(|_| Error::Argument)? + lo - at;
                    current[lo..hi]
                        .copy_from_slice(&physical[&span.serial].bytes[start..start + hi - lo]);
                }
            }
            at += length;
        }
        timing.advance("canonical-compare");
        if let Some(observation) = &observation {
            delta::merge_changed(
                address,
                expected.ok_or(Error::Argument)?,
                observation.previous_gpu,
                data.ok_or(Error::Argument)?,
                &mut current,
                changed.as_deref().ok_or(Error::Argument)?,
            )?;
        }
        if let Some(expected) = expected.filter(|_| observation.is_none()) {
            if let Some(ranges) = ranges {
                for range in ranges {
                    if expected[range.clone()] != current[range.clone()] {
                        return Err(Error::ConcurrentWrite {
                            address: address
                                .checked_add(range.start as u64)
                                .ok_or(Error::Argument)?,
                            size: range.len(),
                        });
                    }
                }
            } else if expected != current {
                return Err(Error::ConcurrentWrite { address, size });
            }
        }
        if let Some(data) = data {
            let data = if observation.is_some() {
                current.as_slice()
            } else {
                data
            };
            let ranges = selected;
            timing.advance("masked-canonical-store");
            let mut at = 0;
            let mut written: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
            for span in spans {
                let length = span.size as usize;
                let full = [at..at + length];
                if span.cpu_address.is_none() {
                    // One conservative envelope per backing fragment, not a
                    // persistent interval-tree update per tiled texel run.
                    let selected = ranges.unwrap_or(&full);
                    if let Some((lo, hi)) = selected.first().zip(selected.last()) {
                        let lo = lo.start.max(at);
                        let hi = hi.end.min(at + length);
                        if lo < hi {
                            physical
                                .get_mut(&span.serial)
                                .ok_or(Error::Argument)?
                                .invalidate(span.offset + (lo - at) as u64, (hi - lo) as u64)?;
                        }
                    }
                }
                if let (Some(base), Some(ranges)) = (span.cpu_address, ranges) {
                    let local: Vec<_> = ranges
                        .iter()
                        .filter_map(|range| {
                            let lo = range.start.max(at);
                            let hi = range.end.min(at + length);
                            (lo < hi).then(|| lo - at..hi - at)
                        })
                        .collect();
                    // Preserve exact texel holes while publishing the touched
                    // watch pages once, rather than once per tiled byte run.
                    memory
                        .canonical_write_ranges(
                            ::memory::GuestAddr::new(base),
                            &data[at..at + length],
                            &local,
                        )
                        .map_err(|_| missing(base, span.size))?;
                }
                for range in ranges.unwrap_or(&full) {
                    let lo = range.start.max(at);
                    let hi = range.end.min(at + length);
                    if lo >= hi {
                        continue;
                    }
                    let offset = (lo - at) as u64;
                    let bytes = &data[lo..hi];
                    if let Some(base) = span.cpu_address {
                        if ranges.is_none() {
                            let base = base.checked_add(offset).ok_or(Error::Argument)?;
                            memory
                                .canonical_write(::memory::GuestAddr::new(base), bytes)
                                .map_err(|_| missing(base, bytes.len() as u64))?;
                        }
                    } else {
                        let start = usize::try_from(
                            span.offset.checked_add(offset).ok_or(Error::Argument)?,
                        )
                        .map_err(|_| Error::Argument)?;
                        let storage = physical.get_mut(&span.serial).ok_or(Error::Argument)?;
                        storage.bytes[start..start + bytes.len()].copy_from_slice(bytes);
                    }
                    written.entry(span.serial).or_default().push((
                        span.offset.checked_add(offset).ok_or(Error::Argument)?,
                        bytes.len() as u64,
                    ));
                }
                at += length;
            }
            // No AddressSpace/backing guard may cross visibility publication:
            // acquired uniform refresh also reads canonical memory.
            if let Some(observation) = observation.as_deref_mut() {
                observation.finish(&mut memory, spans)?;
            }
            drop(memory);
            drop(physical);
            timing.advance("mutation-metadata");
            for (serial, ranges) in written {
                // One canonical mutation, not a separate alias/catalog scan,
                // visibility epoch and lock acquisition for every tiled run.
                // The batch API clips exact holes for all imported wrappers.
                self.note_gpu_write_ranges(serial, &ranges)?;
            }
        }
        Ok(current)
    }
}
