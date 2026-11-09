//! Guest memory access through the shared address space.

use crate::{Fault, KernelError};
use memory::{AddressSpace, GuestAddr};
use std::sync::{Arc, Mutex, MutexGuard};

type Result<T> = std::result::Result<T, KernelError>;

pub(crate) struct GuestWords(Arc<Mutex<AddressSpace>>);

impl std::fmt::Debug for GuestWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Mapped(AddressSpace)")
    }
}

fn fault(addr: u64, size: u64, write: bool) -> KernelError {
    KernelError::Fatal(Fault::Memory { addr, size, write })
}

fn lock(space: &Mutex<AddressSpace>) -> Result<MutexGuard<'_, AddressSpace>> {
    space
        .lock()
        .map_err(|_| KernelError::Fatal(Fault::MemoryPoisoned))
}

impl GuestWords {
    pub fn new(space: Arc<Mutex<AddressSpace>>) -> Self {
        Self(space)
    }

    /// Live memory GetInfo values.
    pub fn info(&self, id: u32) -> Result<Option<u64>> {
        lock(&self.0)?
            .info(id)
            .map_err(|source| KernelError::Fatal(Fault::MemoryInfo { id, source }))
    }

    pub fn alloc(&mut self, size: u64, align: u64) -> Result<u64> {
        lock(&self.0)?
            .kernel_alloc(size, align)
            .map(GuestAddr::get)
            .map_err(|source| {
                KernelError::Fatal(Fault::MemoryAllocation {
                    size,
                    align,
                    source,
                })
            })
    }

    pub fn readable(&self, addr: u64, len: u64) -> Result<bool> {
        if addr.checked_add(len).is_none() {
            return Ok(false);
        }
        let space = lock(&self.0)?;
        let mut bytes = [0; 4096];
        let mut offset = 0;
        while offset < len {
            let count = (len - offset).min(bytes.len() as u64) as usize;
            if space
                .read(GuestAddr::new(addr + offset), &mut bytes[..count])
                .is_err()
            {
                return Ok(false);
            }
            offset += count as u64;
        }
        Ok(true)
    }

    pub fn read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>> {
        addr.checked_add(len as u64)
            .ok_or_else(|| fault(addr, len as u64, false))?;
        let mut bytes = vec![0; len];
        lock(&self.0)?
            .read(GuestAddr::new(addr), &mut bytes)
            .map_err(|_| fault(addr, len as u64, false))?;
        Ok(bytes)
    }

    pub fn write_bytes(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        addr.checked_add(bytes.len() as u64)
            .ok_or_else(|| fault(addr, bytes.len() as u64, true))?;
        lock(&self.0)?
            .write(GuestAddr::new(addr), bytes)
            .map_err(|_| fault(addr, bytes.len() as u64, true))
    }

    /// The map guard covers the entire read/compare/write transaction.
    pub fn cas_u32(&mut self, addr: u64, expected: &mut u32, new: u32) -> Result<bool> {
        addr.checked_add(4).ok_or_else(|| fault(addr, 4, true))?;
        let mut space = lock(&self.0)?;
        let mut bytes = [0; 4];
        space
            .read(GuestAddr::new(addr), &mut bytes)
            .map_err(|_| fault(addr, 4, false))?;
        let current = u32::from_le_bytes(bytes);
        if current != *expected {
            *expected = current;
            return Ok(false);
        }
        space
            .write(GuestAddr::new(addr), &new.to_le_bytes())
            .map_err(|_| fault(addr, 4, true))?;
        Ok(true)
    }

    pub fn read_u16(&self, addr: u64) -> Result<u16> {
        let bytes = self.read_bytes(addr, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }
    pub fn write_u16(&mut self, addr: u64, value: u16) -> Result<()> {
        self.write_bytes(addr, &value.to_le_bytes())
    }
    pub fn read_u32(&self, addr: u64) -> Result<u32> {
        let bytes = self.read_bytes(addr, 4)?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("four bytes")))
    }
    pub fn write_u32(&mut self, addr: u64, value: u32) -> Result<()> {
        self.write_bytes(addr, &value.to_le_bytes())
    }
    pub fn read_u64(&self, addr: u64) -> Result<u64> {
        let bytes = self.read_bytes(addr, 8)?;
        Ok(u64::from_le_bytes(bytes.try_into().expect("eight bytes")))
    }
    pub fn write_u64(&mut self, addr: u64, value: u64) -> Result<()> {
        self.write_bytes(addr, &value.to_le_bytes())
    }
    pub fn read_u32s(&self, addr: u64, count: usize) -> Result<Vec<u32>> {
        let len = count
            .checked_mul(4)
            .ok_or_else(|| fault(addr, u64::MAX, false))?;
        Ok(self
            .read_bytes(addr, len)?
            .chunks_exact(4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")))
            .collect())
    }
}

impl crate::Kernel {
    pub fn write_u32(&mut self, addr: u64, value: u32) -> Result<()> {
        self.words.write_u32(addr, value)
    }
    pub fn read_u32(&self, addr: u64) -> Result<u32> {
        self.words.read_u32(addr)
    }
    pub fn write_u64(&mut self, addr: u64, value: u64) -> Result<()> {
        self.words.write_u64(addr, value)
    }
    pub fn read_u64(&self, addr: u64) -> Result<u64> {
        self.words.read_u64(addr)
    }
    pub fn write_bytes(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        self.words.write_bytes(addr, bytes)
    }
}
