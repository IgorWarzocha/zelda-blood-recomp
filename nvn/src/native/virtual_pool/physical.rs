//! Canonical bytes and their mutation witness share one storage lock.
use super::*;
use crate::native::DeviceSession;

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

    pub(in crate::native) fn comparison_bytes(
        &self,
        range: std::ops::Range<usize>,
    ) -> Result<&[u8], Error> {
        self.bytes.get(range).ok_or(Error::Argument)
    }

    /// Advance the comparison's invalidation cut under the same backing lock
    /// that exposes its bytes. This does not grant GPU ownership.
    pub(in crate::native) fn consume_changes(
        &self,
        cut: &mut u64,
        changed: impl FnMut(u64, u64),
    ) -> Result<(), Error> {
        if *cut > self.epoch {
            return Err(Error::Argument);
        }
        if *cut < self.epoch {
            self.versions.visit_newer(*cut, changed);
            *cut = self.epoch;
        }
        Ok(())
    }
}

impl DeviceSession {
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
