use super::super::Runtime;
use super::*;
mod delta;

struct PublicationObservation<'a> {
    original: Option<&'a ::memory::CpuWriteStamp>,
    previous_gpu: &'a [u8],
    after: Option<::memory::CpuWriteStamp>,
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
    /// CPU imports can wrap overlapping native bytes with different physical
    /// serials. A DMA write invalidates source proofs for every such wrapper.
    pub(in crate::native) fn gpu_write_alias_spans(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<Vec<Span>, Error> {
        let span = self.pool_catalog()?.storage_span(serial, offset, size)?;
        let Some(base) = span.cpu_address else {
            return Ok(vec![span]);
        };
        let end = base.checked_add(size).ok_or(Error::Argument)?;
        Ok(self
            .pool_catalog()?
            .entries
            .iter()
            .filter_map(|(&object, pool)| {
                let Storage::Guest(other) = pool.storage else {
                    return None;
                };
                let lo = base.max(other);
                let hi = end.min(other.saturating_add(pool.info.size));
                (lo < hi).then_some(Span {
                    serial: pool.info.serial,
                    pool: object,
                    offset: lo - other,
                    size: hi.saturating_sub(lo),
                    storage_size: pool.info.size,
                    cpu_address: Some(lo),
                })
            })
            .collect())
    }

    pub(in crate::native) fn gpu_cpu_word_spans(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Vec<Span>, Error> {
        let catalog = self.pool_catalog()?;
        let mut spans = Vec::new();
        for pool in catalog.entries.values().map(|pool| pool.info) {
            if let Some(base) = pool.cpu_base {
                if address >= base
                    && address
                        .checked_add(size)
                        .is_some_and(|end| end <= base.saturating_add(pool.size))
                {
                    spans.push(catalog.storage_span(pool.serial, address - base, size)?);
                }
            }
        }
        Ok(spans)
    }
    /// Deferred operand classification includes CPU-only pools and partial
    /// overlap, unlike the canonical GPU-visible address lookup.
    pub(in crate::native) fn cpu_pool_overlap(&self, address: u64, size: u64) -> bool {
        if size == 0 {
            return false;
        }
        let Some(end) = address.checked_add(size) else {
            return true;
        };
        self.pool_catalog().map_or(true, |catalog| {
            catalog.entries.values().any(|p| {
                p.info
                    .cpu_base
                    .is_some_and(|base| address < base.saturating_add(p.info.size) && base < end)
            })
        })
    }
    pub(in crate::native) fn gpu_contiguous(&self, address: u64) -> Result<Span, Error> {
        self.pool_catalog()?
            .contiguous(address)
            .map_err(|error| error.context(format!("resolve unsized GPU buffer at {address:#x}")))
    }

    pub(in crate::native) fn pool_info(&self, object: u64) -> Result<PoolInfo, Error> {
        self.pool_catalog()?.info(object)
    }

    pub(in crate::native) fn gpu_pool(&self, address: u64) -> Result<PoolInfo, Error> {
        self.pool_catalog()?.find(address).map(|(_, info)| info)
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

    /// Backing access for executor mirrors, including physical GPU_NO_ACCESS
    /// storage reachable only through a virtual pool. A retired serial fails.
    pub(in crate::native) fn gpu_storage_read(
        &self,
        serial: u64,
        offset: u64,
        size: usize,
    ) -> Result<Vec<u8>, Error> {
        let span = self
            .pool_catalog()?
            .storage_span(serial, offset, size as u64)?;
        self.counter_span_dependency(&[span])?;
        self.storage_access(span.offset, size, &[span], None, None)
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
        let mut current = vec![0; size];
        timing.advance("canonical-read");
        let mut at = 0;
        for span in spans {
            let length = usize::try_from(span.size).map_err(|_| Error::Argument)?;
            let out = &mut current[at..at + length];
            if let Some(base) = span.cpu_address {
                memory
                    .canonical_read(::memory::GuestAddr::new(base), out)
                    .map_err(|_| missing(base, span.size))?;
            } else {
                let start = usize::try_from(span.offset).map_err(|_| Error::Argument)?;
                out.copy_from_slice(&physical[&span.serial][start..start + length]);
            }
            at += length;
        }
        timing.advance("canonical-compare");
        let inherited_ranges = if let Some(observation) = &observation {
            Some(delta::merge(
                address,
                expected.ok_or(Error::Argument)?,
                observation.previous_gpu,
                data.ok_or(Error::Argument)?,
                &mut current,
                ranges.ok_or(Error::Argument)?,
            )?)
        } else {
            None
        };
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
            let ranges = inherited_ranges.as_deref().or(ranges);
            timing.advance("masked-canonical-store");
            let mut at = 0;
            let mut written: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
            for span in spans {
                let length = span.size as usize;
                let full = [at..at + length];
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
                        physical.get_mut(&span.serial).unwrap()[start..start + bytes.len()]
                            .copy_from_slice(bytes);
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
            if let Some(observation) = observation.as_mut()
                && let [span] = spans
                && let Some(base) = span.cpu_address
            {
                observation.after = Some(
                    memory
                        .cpu_write_stamp(::memory::GuestAddr::new(base), span.size)
                        .map_err(|_| Error::Argument)?
                        .ok_or_else(|| {
                            Error::Unsupported(
                                "inherited canonical publication lost native CPU observation"
                                    .into(),
                            )
                        })?,
                );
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
