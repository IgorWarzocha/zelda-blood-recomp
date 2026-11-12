//! Watched imported bytes and exclusive private host mappings.
use super::*;

impl Buffer {
    pub(in crate::gpu) fn bytes(&self, device: &ash::Device) -> Result<Vec<u8>, Error> {
        self.bytes_range(device, 0, self.size)
    }

    pub(in crate::gpu) fn bytes_range(
        &self,
        device: &ash::Device,
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>, Error> {
        if let Some(range) = &self.imported {
            self.checked_range(offset, size)?;
            return range.read(offset, size).map_err(|error| {
                eprintln!("vk host import read: {error:?}");
                Error::Memory
            });
        }
        self.with_mapped_bytes_range(device, offset, size, |bytes| bytes.to_vec())
    }

    fn checked_range(&self, offset: u64, size: u64) -> Result<std::ops::Range<usize>, Error> {
        if !self.host_access {
            return Err(Error::Memory);
        }
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= self.size)
            .ok_or(Error::Memory)?;
        let start = usize::try_from(offset).map_err(|_| Error::Memory)?;
        let end = usize::try_from(end).map_err(|_| Error::Memory)?;
        if end - start > isize::MAX as usize {
            return Err(Error::Memory);
        }
        Ok(start..end)
    }

    /// Caller owns exclusive mapping access and has proved GPU completion.
    /// Imported guest memory must retain its watched-access path, not a slice.
    pub(in crate::gpu) fn with_mapped_bytes_range<R>(
        &self,
        device: &ash::Device,
        offset: u64,
        size: u64,
        read: impl FnOnce(&[u8]) -> R,
    ) -> Result<R, Error> {
        let range = self.checked_range(offset, size)?;
        if self.imported.is_some() {
            return Err(Error::Memory);
        }
        if range.is_empty() {
            return Ok(read(&[]));
        }
        if let Some(pointer) = self.host_mapping {
            let bytes = unsafe {
                std::slice::from_raw_parts((pointer as *const u8).add(range.start), range.len())
            };
            return Ok(read(bytes));
        }
        let pointer =
            unsafe { device.map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty()) }
                .map_err(|_| Error::Memory)?;
        struct Mapping<'a> {
            device: &'a ash::Device,
            memory: vk::DeviceMemory,
        }
        impl Drop for Mapping<'_> {
            fn drop(&mut self) {
                unsafe { self.device.unmap_memory(self.memory) };
            }
        }
        let _mapping = Mapping {
            device,
            memory: self.memory,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(pointer.cast::<u8>().add(range.start), range.len())
        };
        Ok(read(bytes))
    }

    pub(in crate::gpu) fn upload(
        &self,
        device: &ash::Device,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        if !self.host_access {
            return Err(Error::Memory);
        }
        if offset
            .checked_add(bytes.len() as u64)
            .is_none_or(|end| end > self.size)
        {
            return Err(Error::Memory);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        if let Some(range) = &self.imported {
            return range.write(offset, bytes).map_err(|error| {
                eprintln!("vk host import write: {error:?}");
                Error::Memory
            });
        }
        if let Some(pointer) = self.host_mapping {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (pointer as *mut u8).add(offset as usize),
                    bytes.len(),
                )
            };
            return Ok(());
        }
        let pointer =
            unsafe { device.map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty()) }
                .map_err(|_| Error::Memory)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                pointer.cast::<u8>().add(offset as usize),
                bytes.len(),
            )
        };
        unsafe { device.unmap_memory(self.memory) };
        Ok(())
    }
}
