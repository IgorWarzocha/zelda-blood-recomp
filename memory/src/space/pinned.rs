//! An owned lifetime token for external devices using canonical guest pages.
use super::AddressSpace;
use crate::host::HostMap;
use crate::{Error, GuestAddr};
use std::sync::{Arc, Mutex, MutexGuard};

/// Owned read-write pages, stable until this token is dropped. A foreign buffer
/// must be destroyed and its work completed before releasing this token.
/// Keeping the token also keeps the entire address-space reservation alive.
pub struct PinnedHostRange {
    space: Arc<Mutex<AddressSpace>>,
    address: u64,
    canonical: u64,
    guard: Option<crate::CpuGuard>,
    size: u64,
    id: u64,
}

impl PinnedHostRange {
    pub fn new(space: Arc<Mutex<AddressSpace>>, addr: GuestAddr, size: u64) -> Result<Self, Error> {
        let (id, canonical, cpu_guard) = {
            let mut guard = space
                .lock()
                .map_err(|_| failure("pin lock poisoned", addr.get(), size))?;
            guard.ready()?;
            let canonical = guard
                .host
                .canonical_address(addr.get(), size)
                .map_err(|_| failure("pin canonical view", addr.get(), size))?;
            let id = guard.host.pin(addr.get(), size).map_err(|_| {
                failure(
                    "pin requires owned committed read-write pages",
                    addr.get(),
                    size,
                )
            })?;
            (id, canonical, guard.cpu_guard())
        };
        Ok(Self {
            space,
            address: addr.get(),
            canonical,
            guard: cpu_guard,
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
    /// Stable internal GPU/publication pointer; never CPU visibility admission.
    pub fn canonical_address(&self) -> u64 {
        self.canonical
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
        let address = self
            .address
            .checked_add(offset)
            .ok_or_else(|| failure("pinned range address overflow", self.address, size))?;
        Ok(GuestAddr::new(address))
    }

    /// Fault-safe CPU observation; this does not form a Rust view of guest RAM.
    pub fn read(&self, offset: u64, size: u64) -> Result<Vec<u8>, Error> {
        self.at(offset, size)?;
        let mut bytes = vec![0; usize::try_from(size).map_err(|_| Error::TooLarge { size })?];
        self.read_into(offset, &mut bytes)?;
        Ok(bytes)
    }

    /// Fault-safe bounded copy without locking the address space.
    ///
    /// The live pin prevents decommit, unmap and removal of read permission;
    /// its Arc keeps the reservation alive. Borrowing this token keeps that
    /// proof valid through the copy, so no mutable HostMap metadata is read.
    /// process_vm_readv avoids a Rust reference to concurrently written guest
    /// RAM. This is not a coherent snapshot or synchronization with writers.
    /// A failed copy may leave a prefix in `out`.
    pub fn read_into(&self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        let size = out.len() as u64;
        let addr = self.at(offset, size)?;
        HostMap::read_cpu(self.guard.as_ref(), addr.get(), out)
    }

    pub fn write(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let addr = self.at(offset, bytes.len() as u64)?;
        self.lock()?.write(addr, bytes)
    }

    /// Complete internal canonical read into owned output, without a zero pass.
    /// The live pin retains the same backing and permissions through the copy.
    /// A short/error copy exposes no partial bytes and grants no CPU admission.
    pub fn canonical_read(&self, offset: u64, size: u64) -> Result<Vec<u8>, Error> {
        let addr = self.at(offset, size)?;
        let length = usize::try_from(size).map_err(|_| Error::TooLarge { size })?;
        let mut bytes = Vec::new();
        if HostMap::read_append(self.canonical + offset, length, &mut bytes) {
            Ok(bytes)
        } else {
            Err(Error::Unreadable {
                addr: addr.get(),
                size,
            })
        }
    }

    pub fn canonical_read_into(&self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        let addr = self.at(offset, out.len() as u64)?;
        if HostMap::read(self.canonical + offset, out) {
            Ok(())
        } else {
            Err(Error::Unreadable {
                addr: addr.get(),
                size: out.len() as u64,
            })
        }
    }

    pub fn canonical_write(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let addr = self.at(offset, bytes.len() as u64)?;
        self.lock()?.canonical_write(addr, bytes)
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
