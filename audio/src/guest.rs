//! Access to the runtime's owned guest mappings, not a second copy of guest RAM.

use std::sync::{Arc, Mutex};

use memory::{AddressSpace, GuestAddr};

use crate::Error;

mod visibility;

/// Original process publication, called outside audio and address-space owners.
pub type CpuVisibility = Arc<dyn Fn(&[(u64, u64)], bool) -> Result<(), Error> + Send + Sync>;

#[derive(Clone)]
pub struct GuestMemory {
    space: Arc<Mutex<AddressSpace>>,
    visibility: Option<CpuVisibility>,
}

impl GuestMemory {
    pub fn new(space: Arc<Mutex<AddressSpace>>) -> Self {
        Self {
            space,
            visibility: None,
        }
    }

    pub fn with_visibility(mut self, visibility: CpuVisibility) -> Self {
        self.visibility = Some(visibility);
        self
    }

    pub(crate) fn observes_cpu(&self) -> bool {
        self.visibility.is_some()
    }

    pub fn read_into(&self, address: u64, out: &mut [u8]) -> Result<(), Error> {
        self.space
            .lock()
            .map_err(|_| Error::Rejected("guest memory lock poisoned"))?
            .read(GuestAddr::new(address), out)
            .map_err(|_| Error::Rejected("audio guest range is not readable"))
    }

    pub fn write(&mut self, address: u64, src: &[u8]) -> Result<(), Error> {
        self.space
            .lock()
            .map_err(|_| Error::Rejected("guest memory lock poisoned"))?
            .write(GuestAddr::new(address), src)
            .map_err(|_| Error::Rejected("audio guest range is not writable"))
    }

    pub fn read_i16(&self, address: u64) -> Result<i16, Error> {
        let mut bytes = [0; 2];
        self.read_into(address, &mut bytes)?;
        Ok(i16::from_le_bytes(bytes))
    }

    pub fn read_i32(&self, address: u64) -> Result<i32, Error> {
        let mut bytes = [0; 4];
        self.read_into(address, &mut bytes)?;
        Ok(i32::from_le_bytes(bytes))
    }

    pub fn read_u32(&self, address: u64) -> Result<u32, Error> {
        Ok(self.read_i32(address)? as u32)
    }

    pub fn read_f32(&self, address: u64) -> Result<f32, Error> {
        Ok(f32::from_bits(self.read_u32(address)?))
    }

    pub(crate) fn check_readable(&self, address: u64, bytes: u64) -> Result<(), Error> {
        if address == 0 || address.checked_add(bytes).is_none() {
            return Err(Error::Rejected("audio guest ring range overflows"));
        }
        let space = self
            .space
            .lock()
            .map_err(|_| Error::Rejected("guest memory lock poisoned"))?;
        if !space.readable(GuestAddr::new(address), bytes) {
            return Err(Error::Rejected("audio guest ring is not readable"));
        }
        Ok(())
    }

    pub(crate) fn write_prepared(&mut self, address: u64, bytes: &[u8]) -> Result<(), Error> {
        let mut space = self
            .space
            .lock()
            .map_err(|_| Error::Rejected("guest memory lock poisoned"))?;
        let addr = GuestAddr::new(address);
        space
            .thaw(addr, bytes.len() as u64)
            .and_then(|()| space.write(addr, bytes))
            .map_err(|_| Error::Rejected("audio guest ring is not writable"))
    }

    pub(crate) fn atomic_load_u32(&self, address: u64) -> Result<u32, Error> {
        self.space
            .lock()
            .map_err(|_| Error::Rejected("guest memory lock poisoned"))?
            .atomic_load_u32(GuestAddr::new(address))
            .map_err(|_| Error::Rejected("audio guest counter is not readable or aligned"))
    }

    pub(crate) fn atomic_store_u32(&mut self, address: u64, value: u32) -> Result<(), Error> {
        self.space
            .lock()
            .map_err(|_| Error::Rejected("guest memory lock poisoned"))?
            .atomic_store_u32(GuestAddr::new(address), value)
            .map_err(|_| Error::Rejected("audio guest counter is not writable or aligned"))
    }
}
