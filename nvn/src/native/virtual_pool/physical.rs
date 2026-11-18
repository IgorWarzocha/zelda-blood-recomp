//! Canonical bytes and their mutation witness share one storage lock.
use super::super::Runtime;
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct CanonicalWitness {
    serial: u64,
    offset: u64,
    size: u64,
    version: u64,
}

pub(in crate::native) struct Physical {
    pub(super) bytes: Vec<u8>,
    versions: super::super::range_versions::Versions,
    epoch: u64,
}

impl Physical {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            versions: Default::default(),
            epoch: 0,
        }
    }

    // Invalidate before touching bytes, including on a later failed store.
    // Neither a partial mutation nor visibility-publication delay can reuse an
    // old witness. Callers hold this storage's mutex throughout both steps.
    pub(super) fn invalidate(&mut self, offset: u64, size: u64) -> Result<(), Error> {
        bounds(offset, size, self.bytes.len() as u64)?;
        self.epoch = self.epoch.checked_add(1).ok_or(Error::Argument)?;
        self.versions.write(offset, size, self.epoch)
    }

    /// The clock belongs to this exact leased backing and the copied bytes
    /// observed under its lock. It is not a per-range version or GPU lineage.
    pub(super) fn read(&self, offset: u64, size: usize) -> Result<(Vec<u8>, u64), Error> {
        let start = usize::try_from(offset).map_err(|_| Error::Argument)?;
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        let bytes = self.bytes.get(start..end).ok_or(Error::Argument)?.to_vec();
        Ok((bytes, self.epoch))
    }

    pub(in crate::native) fn unchanged_since(
        &self,
        offset: u64,
        size: u64,
        captured: u64,
    ) -> Result<bool, Error> {
        bounds(offset, size, self.bytes.len() as u64)?;
        Ok(captured <= self.epoch
            && (captured == self.epoch || self.versions.version(offset, size)? <= captured))
    }
}

impl Runtime {
    pub(in crate::native) fn physical_canonical_witness(
        &self,
        span: Span,
    ) -> Result<Option<CanonicalWitness>, Error> {
        if span.cpu_address.is_some() {
            return Ok(None);
        }
        let storage = {
            let catalog = self.pool_catalog()?;
            let pool = catalog.entries.get(&span.pool).ok_or(Error::Argument)?;
            if pool.info.serial != span.serial {
                return Err(Error::Argument);
            }
            let Storage::Physical(storage) = &pool.storage else {
                return Err(Error::Argument);
            };
            storage.clone()
        };
        let storage = storage.lock().map_err(|_| Error::Argument)?;
        bounds(span.offset, span.size, storage.bytes.len() as u64)?;
        Ok(Some(CanonicalWitness {
            serial: span.serial,
            offset: span.offset,
            size: span.size,
            version: storage.versions.version(span.offset, span.size)?,
        }))
    }
}
