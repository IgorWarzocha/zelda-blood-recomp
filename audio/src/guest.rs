//! Guest bytes the mixer and the decoders read and write.
//!
//! The C runtime treats a guest address as a host pointer. Callers map those
//! ranges here before a mix or a picture copy. Addresses do not alias a host
//! pointer in this crate.

use crate::Error;

#[derive(Clone, Debug)]
struct Region {
    base: u64,
    bytes: Vec<u8>,
}

/// Mapped guest ranges keyed by base address.
#[derive(Clone, Debug, Default)]
pub struct GuestMemory {
    regions: Vec<Region>,
}

impl GuestMemory {
    pub fn new() -> Self {
        Self {
            regions: Vec::new(),
        }
    }

    /// Replace or insert the bytes at `base`.
    pub fn map(&mut self, base: u64, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        if let Some(region) = self.regions.iter_mut().find(|region| region.base == base) {
            region.bytes = bytes;
        } else {
            self.regions.push(Region { base, bytes });
        }
    }

    pub fn read(&self, address: u64, len: usize) -> Result<&[u8], Error> {
        let region = self.region(address, len)?;
        let offset = (address - region.base) as usize;
        Ok(&region.bytes[offset..offset + len])
    }

    pub fn write(&mut self, address: u64, src: &[u8]) -> Result<(), Error> {
        let index = self.index(address, src.len())?;
        let region = &mut self.regions[index];
        let offset = (address - region.base) as usize;
        region.bytes[offset..offset + src.len()].copy_from_slice(src);
        Ok(())
    }

    pub fn read_i16(&self, address: u64) -> Result<i16, Error> {
        let bytes = self.read(address, 2)?;
        Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn read_i32(&self, address: u64) -> Result<i32, Error> {
        let bytes = self.read(address, 4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn read_u32(&self, address: u64) -> Result<u32, Error> {
        Ok(self.read_i32(address)? as u32)
    }

    pub fn read_f32(&self, address: u64) -> Result<f32, Error> {
        let bytes = self.read(address, 4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn region(&self, address: u64, len: usize) -> Result<&Region, Error> {
        Ok(&self.regions[self.index(address, len)?])
    }

    fn index(&self, address: u64, len: usize) -> Result<usize, Error> {
        let end = address
            .checked_add(len as u64)
            .ok_or(Error::Rejected("guest range wraps"))?;
        self.regions
            .iter()
            .position(|region| {
                let region_end = region.base + region.bytes.len() as u64;
                address >= region.base && end <= region_end
            })
            .ok_or(Error::Rejected("guest address is not mapped"))
    }
}
