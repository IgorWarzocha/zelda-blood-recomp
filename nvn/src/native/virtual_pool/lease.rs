//! Storage ownership independent of catalog retirement or virtual remapping.
use super::super::Runtime;
use super::*;
use std::sync::Arc;
mod publication;
pub(in crate::native) use publication::{
    PublishPage, PublishRenewal, PublishedSource, merge_gpu_bytes, verify_gpu_bytes,
};

pub(in crate::native) enum BackingLease {
    Guest {
        memory: Arc<Mutex<::memory::AddressSpace>>,
        _pin: ::memory::PinnedHostRange,
        base: u64,
    },
    Physical(Arc<Mutex<Physical>>),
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
        self.read_with_physical_epoch(offset, size)
            .map(|(bytes, _)| bytes)
    }

    pub(in crate::native) fn read_with_physical_epoch(
        &self,
        offset: u64,
        size: usize,
    ) -> Result<(Vec<u8>, Option<u64>), Error> {
        match self {
            Self::Guest {
                _pin: pin, base, ..
            } => {
                let address = base.checked_add(offset).ok_or(Error::Argument)?;
                let pin_offset = address.checked_sub(pin.address()).ok_or(Error::Argument)?;
                pin.canonical_read(pin_offset, size as u64)
                    .map(|bytes| (bytes, None))
                    .map_err(|_| missing(address, size as u64))
            }
            Self::Physical(storage) => {
                let storage = storage.lock().map_err(|_| Error::Argument)?;
                let (bytes, epoch) = storage.read(offset, size)?;
                Ok((bytes, Some(epoch)))
            }
        }
    }
}
