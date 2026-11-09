//! Memory authority: either the explicit deterministic model or the shared guest map.

use crate::modelmem::ModelWords;
use crate::{Fault, KernelError};
use memory::{AddressSpace, GuestAddr};
use std::sync::{Arc, Mutex, MutexGuard};

type Result<T> = std::result::Result<T, KernelError>;

pub(crate) enum GuestWords {
    Model { words: ModelWords, bump: u64 },
    Mapped(Arc<Mutex<AddressSpace>>),
}

impl std::fmt::Debug for GuestWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Model { words, bump } => f
                .debug_struct("Model")
                .field("words", words)
                .field("bump", bump)
                .finish(),
            Self::Mapped(_) => f.write_str("Mapped(AddressSpace)"),
        }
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
    pub fn new() -> Self {
        Self::Model {
            words: ModelWords::new(),
            bump: memory::KERNEL_BASE.get(),
        }
    }

    /// Live memory GetInfo values. The model supplies its layout separately.
    pub fn info(&self, id: u32) -> Result<Option<u64>> {
        match self {
            Self::Model { .. } => Ok(None),
            Self::Mapped(space) => lock(space)?
                .info(id)
                .map_err(|source| KernelError::Fatal(Fault::MemoryInfo { id, source })),
        }
    }

    pub fn alloc(&mut self, size: u64, align: u64) -> Result<u64> {
        match self {
            Self::Mapped(space) => lock(space)?
                .kernel_alloc(size, align)
                .map(GuestAddr::get)
                .map_err(|source| {
                    KernelError::Fatal(Fault::MemoryAllocation {
                        size,
                        align,
                        source,
                    })
                }),
            Self::Model { words, bump } => {
                let align = align.max(1);
                let base = bump
                    .checked_add(align - 1)
                    .map(|v| v / align * align)
                    .ok_or_else(|| fault(*bump, size, true))?;
                *bump = base
                    .checked_add(size)
                    .ok_or_else(|| fault(base, size, true))?;
                words.mark_readable(base, size);
                Ok(base)
            }
        }
    }

    /// Model-only range declaration; mapped memory must already be readable.
    pub fn mark_readable(&mut self, addr: u64, len: u64) -> Result<()> {
        match self {
            Self::Model { words, .. } => {
                words.mark_readable(addr, len);
                Ok(())
            }
            Self::Mapped(_) => {
                if self.readable(addr, len)? {
                    Ok(())
                } else {
                    Err(fault(addr, len, false))
                }
            }
        }
    }

    pub fn readable(&self, addr: u64, len: u64) -> Result<bool> {
        if addr.checked_add(len).is_none() {
            return Ok(false);
        }
        match self {
            Self::Model { words, .. } => Ok(words.readable(addr, len)),
            Self::Mapped(space) => {
                let space = lock(space)?;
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
        }
    }

    pub fn read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>> {
        addr.checked_add(len as u64)
            .ok_or_else(|| fault(addr, len as u64, false))?;
        match self {
            Self::Model { words, .. } => Ok(words.read_bytes(addr, len)),
            Self::Mapped(space) => {
                let mut bytes = vec![0; len];
                lock(space)?
                    .read(GuestAddr::new(addr), &mut bytes)
                    .map_err(|_| fault(addr, len as u64, false))?;
                Ok(bytes)
            }
        }
    }

    pub fn write_bytes(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        addr.checked_add(bytes.len() as u64)
            .ok_or_else(|| fault(addr, bytes.len() as u64, true))?;
        match self {
            Self::Model { words, .. } => {
                words.write_bytes(addr, bytes);
                Ok(())
            }
            Self::Mapped(space) => lock(space)?
                .write(GuestAddr::new(addr), bytes)
                .map_err(|_| fault(addr, bytes.len() as u64, true)),
        }
    }

    /// The map guard covers the entire read/compare/write transaction.
    pub fn cas_u32(&mut self, addr: u64, expected: &mut u32, new: u32) -> Result<bool> {
        match self {
            Self::Model { words, .. } => Ok(words.cas_u32(addr, expected, new)),
            Self::Mapped(space) => {
                addr.checked_add(4).ok_or_else(|| fault(addr, 4, true))?;
                let mut space = lock(space)?;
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
        }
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
    pub fn mark_readable(&mut self, addr: u64, len: u64) -> Result<()> {
        self.words.mark_readable(addr, len)
    }
    pub fn write_bytes(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        self.words.write_bytes(addr, bytes)
    }
}
