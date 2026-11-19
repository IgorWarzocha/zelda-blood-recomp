//! Keep captured bytes independent of the batch that validated their proof.
use super::*;
use crate::native::DeviceSession;

const SLAB: u64 = 8 * 1024 * 1024;

impl DeviceSession {
    pub(super) fn capture_cpu_payloads(
        &self,
        serial: u64,
        spans: &[Span],
    ) -> Result<Vec<SourceSlice>, Error> {
        {
            let catalog = self.pool_catalog()?;
            for span in spans {
                let current = catalog.storage_span(serial, span.offset, span.size)?;
                if current.cpu_address != span.cpu_address {
                    return Err(Error::Argument.context("queued CPU capture mapping changed"));
                }
            }
        }
        self.counter_span_dependency(spans)?;
        let memory = self.shared.memory.lock().map_err(|_| Error::Argument)?;
        for span in spans {
            let address = span.cpu_address.ok_or(Error::Argument)?;
            if !memory.readable(::memory::GuestAddr::new(address), span.size) {
                return Err(missing(address, span.size));
            }
        }
        let mut result = Vec::with_capacity(spans.len());
        let mut rest = spans;
        while let Some(first) = rest.first() {
            // Only bytes from this physical slab share a retention owner.
            // Read sparse holes without storing padding or widening proofs.
            let slab = first.offset / SLAB;
            let count = rest.partition_point(|span| span.offset / SLAB == slab);
            let parts = &rest[..count];
            let bytes = read_slab(&memory, serial, parts)?;
            let mut offset = 0;
            for part in parts {
                let size = usize::try_from(part.size).map_err(|_| Error::Argument)?;
                result.push(SourceSlice {
                    bytes: bytes.clone(),
                    offset,
                    size,
                });
                offset += size;
            }
            rest = &rest[count..];
        }
        Ok(result)
    }
}

fn read_slab(
    memory: &::memory::AddressSpace,
    serial: u64,
    parts: &[Span],
) -> Result<Arc<Vec<u8>>, Error> {
    let total = parts.iter().try_fold(0usize, |sum, part| {
        sum.checked_add(usize::try_from(part.size).map_err(|_| Error::Argument)?)
            .ok_or(Error::Argument)
    })?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(total).map_err(|_| {
        Error::Unsupported(format!(
            "cannot allocate queued CPU input backing={serial} bytes={total}"
        ))
    })?;
    let mut first = 0;
    while let Some(part) = parts.get(first) {
        let address = part.cpu_address.ok_or(Error::Argument)?;
        let mut end = address.checked_add(part.size).ok_or(Error::Argument)?;
        let mut next = first + 1;
        while let Some(part) = parts.get(next).filter(|part| part.cpu_address == Some(end)) {
            end = end.checked_add(part.size).ok_or(Error::Argument)?;
            next += 1;
        }
        if append(memory, address, end - address, &mut bytes).is_err() {
            // Contiguous GPU parts can straddle separate CPU reservations.
            // A failed appended read leaves no payload; keep exact faults.
            for part in &parts[first..next] {
                append(
                    memory,
                    part.cpu_address.ok_or(Error::Argument)?,
                    part.size,
                    &mut bytes,
                )?;
            }
        }
        first = next;
    }
    Ok(Arc::new(bytes))
}

fn append(
    memory: &::memory::AddressSpace,
    address: u64,
    size: u64,
    bytes: &mut Vec<u8>,
) -> Result<(), Error> {
    memory
        .canonical_read_append(
            ::memory::GuestAddr::new(address),
            usize::try_from(size).map_err(|_| Error::Argument)?,
            bytes,
        )
        .map_err(|_| missing(address, size))
}

fn missing(address: u64, size: u64) -> Error {
    Error::Memory {
        address,
        size: usize::try_from(size).unwrap_or(usize::MAX),
    }
}
