//! Exact word stores can target the final pool without zeroing tiled scratch.
use super::*;

impl GameRenderer {
    /// Retile one complete subresource into an existing buffer. `written` is
    /// the caller's exact full texel footprint in destination coordinates.
    /// Padding is never initialized or reported as overwritten. A false result
    /// records no destination write and retains the ordinary scratch route.
    pub fn retile_texture_buffer_into(
        &mut self,
        source: u64,
        allocation: u64,
        target: u64,
        offset: u64,
        p: &TextureDetile,
        written: &[(u64, u64)],
    ) -> Result<bool, Error> {
        if !self.direct_retile_target(allocation, target, offset, p, written)? {
            return Ok(false);
        }
        for &(at, size) in written {
            self.ensure_buffer_resident(target, at, size)?;
        }
        // Shared recording declares the source reader and destination writer,
        // retains both physical owners, and orders the exact destination words.
        self.detile_texture_buffer_at(
            source,
            0,
            allocation,
            target,
            offset,
            Some(written),
            None,
            p,
        )?;
        if let Some(publication) = self.buffer_publications.get(&target) {
            publication.overwrite_ranges(written)?;
        }
        Ok(true)
    }

    pub(super) fn direct_retile_target(
        &self,
        allocation: u64,
        target: u64,
        offset: u64,
        p: &TextureDetile,
        written: &[(u64, u64)],
    ) -> Result<bool, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        // The existing shader's aligned branch writes one unique uint for each
        // source word. Its byte-insertion branch instead requires zero scratch
        // and cannot preserve pre-existing neighbouring bytes in a pool.
        if p.mode != 5
            || p.row_bytes % 4 != 0
            || p.base % 4 != 0
            || p.stride % 4 != 0
            || offset % 4 != 0
        {
            return Ok(false);
        }
        let dst = self.buffers.get(&target).ok_or(Error::Missing)?;
        let end = offset.checked_add(allocation).ok_or(Error::Memory)?;
        if end > dst.size {
            return Err(Error::Memory);
        }
        let limits = &self.adapter.limits;
        let alignment = limits.min_storage_buffer_offset_alignment.max(4);
        let delta = offset % alignment;
        let range = allocation
            .checked_add(delta)
            .and_then(|v| v.checked_add(3))
            .map(|v| v & !3)
            .ok_or(Error::Memory)?;
        if range > u64::from(limits.max_storage_buffer_range)
            || (offset - delta)
                .checked_add(range)
                .is_none_or(|end| end > dst.size)
        {
            return Ok(false);
        }
        let mut previous = offset;
        for &(at, size) in written {
            let next = at.checked_add(size).ok_or(Error::Memory)?;
            if at < previous || next > end || (at | size) % 4 != 0 || size == 0 {
                return Err(Error::Memory);
            }
            previous = next;
        }
        if written.is_empty() {
            return Err(Error::Memory);
        }
        Ok(true)
    }
}
