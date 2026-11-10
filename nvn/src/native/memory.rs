use super::{Error, Runtime};
use std::sync::Mutex;

pub(super) struct CpuMemory<'a>(pub &'a Mutex<::memory::AddressSpace>);

impl CpuMemory<'_> {
    pub(super) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; size];
        self.0
            .lock()
            .map_err(|_| Error::Memory { address, size })?
            .read(::memory::GuestAddr::new(address), &mut bytes)
            .map_err(|detail| {
                Error::Memory { address, size }.context(format!("guest CPU read: {detail:?}"))
            })?;
        Ok(bytes)
    }

    pub(super) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), Error> {
        let size = bytes.len();
        self.0
            .lock()
            .map_err(|_| Error::Memory { address, size })?
            .write(::memory::GuestAddr::new(address), bytes)
            .map_err(|detail| {
                Error::Memory { address, size }.context(format!("guest CPU write: {detail:?}"))
            })
    }
}

impl Runtime {
    pub(super) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        CpuMemory(&self.memory).read(address, size)
    }

    pub(super) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), Error> {
        CpuMemory(&self.memory).write(address, bytes)
    }

    /// Detect changed CPU contents before readback. The address-space lock
    /// serializes host API writes, not generated guest raw stores; this is
    /// conflict detection, not an atomic guest/GPU ownership protocol.
    pub(super) fn write_if_unchanged(
        &self,
        address: u64,
        expected: &[u8],
        bytes: &[u8],
    ) -> Result<(), Error> {
        let size = bytes.len();
        if expected.len() != size {
            return Err(Error::Argument);
        }
        let mut space = self
            .memory
            .lock()
            .map_err(|_| Error::Memory { address, size })?;
        let mut current = vec![0; size];
        space
            .read(::memory::GuestAddr::new(address), &mut current)
            .map_err(|_| Error::Memory { address, size })?;
        if current != expected {
            return Err(Error::ConcurrentWrite { address, size });
        }
        space
            .write(::memory::GuestAddr::new(address), bytes)
            .map_err(|_| Error::Memory { address, size })
    }
}

pub(super) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
