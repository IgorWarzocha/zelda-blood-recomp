//! An owned lifetime token for external devices using canonical guest pages.
use super::AddressSpace;
use crate::{Error, GuestAddr};
use std::sync::{Arc, Mutex, MutexGuard};

/// Owned read-write pages, stable until this token is dropped. A foreign buffer
/// must be destroyed and its work completed before releasing this token.
/// Keeping the token also keeps the entire address-space reservation alive.
pub struct PinnedHostRange {
    space: Arc<Mutex<AddressSpace>>,
    address: u64,
    size: u64,
    id: u64,
}

impl PinnedHostRange {
    pub fn new(space: Arc<Mutex<AddressSpace>>, addr: GuestAddr, size: u64) -> Result<Self, Error> {
        let id = {
            let mut guard = space
                .lock()
                .map_err(|_| failure("pin lock poisoned", addr.get(), size))?;
            guard.ready()?;
            guard.host.pin(addr.get(), size).map_err(|_| {
                failure(
                    "pin requires owned committed read-write pages",
                    addr.get(),
                    size,
                )
            })?
        };
        Ok(Self {
            space,
            address: addr.get(),
            size,
            id,
        })
    }

    pub fn address(&self) -> u64 {
        self.address
    }
    pub fn size(&self) -> u64 {
        self.size
    }

    fn lock(&self) -> Result<MutexGuard<'_, AddressSpace>, Error> {
        self.space
            .lock()
            .map_err(|_| failure("pinned range lock poisoned", self.address, self.size))
    }

    fn at(&self, offset: u64, size: u64) -> Result<GuestAddr, Error> {
        if offset.checked_add(size).is_none_or(|end| end > self.size) {
            return Err(failure("pinned range bounds", self.address, size));
        }
        Ok(GuestAddr::new(self.address + offset))
    }

    /// Fault-safe CPU observation; this does not form a Rust view of guest RAM.
    pub fn read(&self, offset: u64, size: u64) -> Result<Vec<u8>, Error> {
        let addr = self.at(offset, size)?;
        let mut bytes = vec![0; usize::try_from(size).map_err(|_| Error::TooLarge { size })?];
        self.lock()?.read(addr, &mut bytes)?;
        Ok(bytes)
    }

    pub fn write(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let addr = self.at(offset, bytes.len() as u64)?;
        self.lock()?.write(addr, bytes)
    }
}

impl Drop for PinnedHostRange {
    fn drop(&mut self) {
        // Only bookkeeping during teardown; a poisoned guest operation must
        // not strand a pin after the foreign buffer has already been freed.
        let mut space = self.space.lock().unwrap_or_else(|error| error.into_inner());
        space.host.unpin(self.id);
    }
}

impl AddressSpace {
    /// Record an actual completed foreign-device write in the existing watch.
    /// This changes metadata only; it never substitutes or copies any bytes.
    pub fn note_external_write(&mut self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        if !self.host.is_writable(addr.get(), size) {
            return Err(Error::NotWritable {
                addr: addr.get(),
                size,
            });
        }
        self.host.mark_dirty(addr.get(), size);
        Ok(())
    }
}

fn failure(what: &'static str, addr: u64, size: u64) -> Error {
    Error::Host { what, addr, size }
}
