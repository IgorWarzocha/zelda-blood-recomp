//! Storage ownership independent of catalog retirement or virtual remapping.
use super::super::Runtime;
use super::*;
use std::sync::Arc;

pub(in crate::native) enum BackingLease {
    Guest {
        memory: Arc<Mutex<::memory::AddressSpace>>,
        _pin: ::memory::PinnedHostRange,
        base: u64,
    },
    Physical(Arc<Mutex<Vec<u8>>>),
}

impl Runtime {
    pub(in crate::native) fn lease_pool_storage(&self, span: Span) -> Result<BackingLease, Error> {
        let physical = {
            let pools = self.pool_catalog()?;
            let pool = pools.entries.get(&span.pool).ok_or(Error::Argument)?;
            if pool.info.serial != span.serial {
                return Err(Error::Argument);
            }
            match &pool.storage {
                Storage::Physical(bytes) => Some(bytes.clone()),
                Storage::Guest(_) => None,
                Storage::Virtual(_) => return Err(Error::Argument),
            }
        };
        if let Some(bytes) = physical {
            return Ok(BackingLease::Physical(bytes));
        }
        let base = span
            .cpu_address
            .ok_or(Error::Argument)?
            .checked_sub(span.offset)
            .ok_or(Error::Argument)?;
        let lo = base & !(::memory::PAGE_SIZE - 1);
        let hi = base
            .checked_add(span.storage_size)
            .and_then(|end| end.checked_add(::memory::PAGE_SIZE - 1))
            .ok_or(Error::Argument)?
            & !(::memory::PAGE_SIZE - 1);
        let pin = ::memory::PinnedHostRange::new(
            self.memory.clone(),
            ::memory::GuestAddr::new(lo),
            hi - lo,
        )
        .map_err(|error| {
            Error::Unsupported(format!(
                "shadow pool {} requires stable writable canonical pages: {error}",
                span.serial
            ))
        })?;
        Ok(BackingLease::Guest {
            memory: self.memory.clone(),
            _pin: pin,
            base,
        })
    }
}

impl BackingLease {
    pub(in crate::native) fn read(&self, offset: u64, size: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; size];
        match self {
            Self::Guest { memory, base, .. } => {
                let address = base.checked_add(offset).ok_or(Error::Argument)?;
                memory
                    .lock()
                    .map_err(|_| missing(address, size as u64))?
                    .read(::memory::GuestAddr::new(address), &mut bytes)
                    .map_err(|_| missing(address, size as u64))?;
            }
            Self::Physical(storage) => {
                let storage = storage.lock().map_err(|_| Error::Argument)?;
                let start = usize::try_from(offset).map_err(|_| Error::Argument)?;
                let end = start.checked_add(size).ok_or(Error::Argument)?;
                bytes.copy_from_slice(storage.get(start..end).ok_or(Error::Argument)?);
            }
        }
        Ok(bytes)
    }

    /// Publish changed bytes under the guest's synchronized GPU ownership.
    /// The fresh page proof detects prior same-value/ABA stores, not just
    /// changed values. It is NOT exclusion against a racing native store:
    /// native guests must wait for canonical release before accessing owned
    /// bytes. The Space guard serializes host accesses, not native execution.
    pub(in crate::native) fn publish_gpu(
        &self,
        offset: u64,
        expected: &[u8],
        previous_gpu: &[u8],
        gpu: &[u8],
        ownership_proof: Option<&::memory::CpuWriteStamp>,
    ) -> Result<(Vec<std::ops::Range<usize>>, Option<::memory::CpuWriteStamp>), Error> {
        if expected.len() != gpu.len() || previous_gpu.len() != gpu.len() {
            return Err(Error::Argument);
        }
        if gpu == previous_gpu {
            // Declared shader write ranges often contain unchanged pages.
            // Preserve their ownership proof without building byte-run masks.
            return Ok((Vec::new(), None));
        }
        let changed = || {
            let mut ranges = Vec::new();
            let mut start = None;
            for i in 0..gpu.len() {
                if gpu[i] != previous_gpu[i] {
                    start.get_or_insert(i);
                } else if let Some(lo) = start.take() {
                    ranges.push(lo..i);
                }
            }
            if let Some(lo) = start {
                ranges.push(lo..gpu.len());
            }
            ranges
        };
        let ranges = changed();
        let verify = |current: &[u8], address: u64| {
            if current == expected {
                return Ok(());
            }
            for range in &ranges {
                if current[range.clone()] != expected[range.clone()] {
                    return Err(Error::ConcurrentWrite {
                        address: address + range.start as u64,
                        size: range.len(),
                    });
                }
            }
            Ok(())
        };
        match self {
            Self::Guest { memory, base, .. } => {
                let address = base.checked_add(offset).ok_or(Error::Argument)?;
                let mut memory = memory
                    .lock()
                    .map_err(|_| missing(address, gpu.len() as u64))?;
                let proof = ownership_proof.ok_or_else(|| {
                    Error::Unsupported(
                        "canonical GPU publication has no native CPU ownership proof".into(),
                    )
                })?;
                // Explicit throughput experiment: trust synchronized GPU
                // ownership plus the exact byte baseline, rather than harvest
                // native write-watch state twice per published page. This
                // deliberately loses same-value/ABA store detection.
                static VALUE_OWNERSHIP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                let value_ownership = *VALUE_OWNERSHIP.get_or_init(|| {
                    let enabled = std::env::var("ZELDA_EXPERIMENT_VALUE_OWNERSHIP")
                        .is_ok_and(|value| value == "1");
                    if enabled {
                        eprintln!("nvn: EXPERIMENT value-only GPU publication ownership; native same-value/ABA stores are not detected");
                    }
                    enabled
                });
                if !value_ownership
                    && !memory.cpu_write_unchanged(proof).map_err(|error| {
                        Error::Unsupported(format!(
                            "canonical GPU ownership observation failed: {error}"
                        ))
                    })?
                {
                    // Observation is page-granular. Conservatively reject a
                    // store on THIS written page even when all values match;
                    // never broaden this to the allocation or claim ABA-safe
                    // merge from byte equality alone.
                    return Err(Error::ConcurrentWrite {
                        address,
                        size: gpu.len(),
                    });
                }
                let mut current = vec![0; gpu.len()];
                memory
                    .read(::memory::GuestAddr::new(address), &mut current)
                    .map_err(|_| missing(address, gpu.len() as u64))?;
                verify(&current, address)?;
                memory
                    .write_ranges(::memory::GuestAddr::new(address), gpu, &ranges)
                    .map_err(|_| missing(address, gpu.len() as u64))?;
                if value_ownership {
                    return Ok((ranges, None));
                }
                // Only a clean, validated writeback may acknowledge its own
                // host writes for subsequent queued writers of this page.
                // The ordinary CPU-input baseline is NOT advanced here.
                let next = memory
                    .cpu_write_stamp(::memory::GuestAddr::new(address), gpu.len() as u64)
                    .map_err(|error| {
                        Error::Unsupported(format!(
                            "canonical GPU publication observation failed: {error}"
                        ))
                    })?
                    .ok_or_else(|| {
                        Error::Unsupported(
                            "canonical GPU publication lost native CPU observation".into(),
                        )
                    })?;
                Ok((ranges, Some(next)))
            }
            Self::Physical(storage) => {
                let mut storage = storage.lock().map_err(|_| Error::Argument)?;
                let start = usize::try_from(offset).map_err(|_| Error::Argument)?;
                let end = start.checked_add(gpu.len()).ok_or(Error::Argument)?;
                let current = storage.get_mut(start..end).ok_or(Error::Argument)?;
                verify(current, offset)?;
                for range in &ranges {
                    current[range.clone()].copy_from_slice(&gpu[range.clone()]);
                }
                Ok((ranges, None))
            }
        }
    }
}
