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
}

pub(super) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
