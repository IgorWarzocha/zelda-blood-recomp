use super::{Error, Runtime, u64_at};

impl Runtime {
    pub(super) fn mapped_api(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        let pool = match name {
            "nvnMemoryPoolFlushMappedRange" | "nvnMemoryPoolInvalidateMappedRange" => true,
            "nvnBufferFlushMappedRange" | "nvnBufferInvalidateMappedRange" => false,
            _ => return Ok(false),
        };
        let (base, size, pool_object, pool_offset) = if pool {
            let (base, size) = self.pool(x[0])?;
            (base, size, x[0], 0)
        } else {
            self.admin_object(x[0], b"BUF\0")?;
            let object = self.read(x[0], 32)?;
            let (base, pool_size) = self.pool(u64_at(&object, 8))?;
            let offset = u64_at(&object, 16);
            let size = u64_at(&object, 24);
            if offset.checked_add(size).is_none_or(|end| end > pool_size) {
                return Err(Error::Argument);
            }
            (
                base.checked_add(offset).ok_or(Error::Argument)?,
                size,
                u64_at(&object, 8),
                offset,
            )
        };
        let offset = x[1];
        let length = x[2];
        if offset > i64::MAX as u64 {
            return if pool { Ok(true) } else { Err(Error::Argument) };
        }
        let length = if pool {
            if offset >= size {
                return Ok(true);
            }
            length.min(size - offset)
        } else {
            if offset > size || length > size - offset {
                return Err(Error::Argument);
            }
            length
        };
        let address = base.checked_add(offset).ok_or(Error::Argument)?;
        address.checked_add(length).ok_or(Error::Argument)?;
        if name.contains("Invalidate") {
            self.cpu_read_completed(address, length)?;
        } else {
            self.release_mapped_cpu_range(pool_object, pool_offset + offset, length)?;
        }
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        Ok(true)
    }
}
