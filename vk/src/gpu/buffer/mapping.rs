//! Watched imported bytes and exclusive private host mappings.
use super::*;

impl Buffer {
    /// The owning registry keeps this initialized lease live. No GPU or host
    /// writes may have been queued after the initial fill.
    pub(in crate::gpu) unsafe fn cached_copy_source_bytes(&self) -> Result<&[u8], Error> {
        if !self.is_cached_copy_source() {
            return Err(Error::Unsupported);
        }
        let pointer = self.host_mapping.ok_or(Error::Memory)?;
        let range = self.checked_range(0, self.size)?;
        Ok(unsafe { std::slice::from_raw_parts(pointer as *const u8, range.len()) })
    }

    pub(in crate::gpu) fn bytes_range(&self, offset: u64, size: u64) -> Result<Vec<u8>, Error> {
        if let Some(range) = &self.imported {
            self.checked_range(offset, size)?;
            return range.read(offset, size).map_err(|error| {
                eprintln!("vk host import read: {error:?}");
                Error::Memory
            });
        }
        self.with_mapped_bytes_range(offset, size, |bytes| bytes.to_vec())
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
        let pointer = self.host_mapping.ok_or(Error::Memory)?;
        let bytes = unsafe {
            std::slice::from_raw_parts((pointer as *const u8).add(range.start), range.len())
        };
        Ok(read(bytes))
    }

    /// Only an unpublished, freshly acquired private snapshot may be filled.
    /// Its coherent VMA lease remains owned until actual completion.
    pub(in crate::gpu) fn fill_snapshot(
        &mut self,
        size: u64,
        fill: impl FnOnce(&mut [std::mem::MaybeUninit<u8>]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if !self.snapshot || self.imported.is_some() || self.sparse.is_some() {
            return Err(Error::Memory);
        }
        let range = self.checked_range(0, size)?;
        let pointer = self.host_mapping.ok_or(Error::Memory)?;
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(
                (pointer as *mut std::mem::MaybeUninit<u8>).add(range.start),
                range.len(),
            )
        };
        fill(bytes)
    }

    pub(in crate::gpu) fn upload(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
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
        let pointer = self.host_mapping.ok_or(Error::Memory)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (pointer as *mut u8).add(offset as usize),
                bytes.len(),
            )
        };
        Ok(())
    }
}
