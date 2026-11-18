//! Complete packed source streams copy into one image region without a gather.
use super::{Error, GameRenderer, Geometry, vk};

impl GameRenderer {
    /// Parts are an ordered, tightly packed byte stream for the complete region.
    /// Return None before recording if its fragment edges cannot be expressed as
    /// aligned texel copies. The caller retains its ordinary packing fallback.
    pub fn copy_buffer_parts_to_texture(
        &mut self,
        image: u64,
        region: vk::BufferImageCopy,
        parts: &[(u64, u64, u64)],
    ) -> Result<Option<usize>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let geometry = Geometry::new(self, image, region)?;
        if region.buffer_offset != 0
            || region.buffer_row_length != 0
            || region.buffer_image_height != 0
        {
            return Err(Error::Memory);
        }
        if geometry.block.0 != 1
            || geometry.block.1 != 1
            || region.image_subresource.aspect_mask != vk::ImageAspectFlags::COLOR
        {
            return Ok(None);
        }
        let mut total = 0u64;
        for &(buffer, offset, size) in parts {
            let source = self.copy_read_buffer(buffer).ok_or(Error::Missing)?;
            if size == 0 || offset.checked_add(size).is_none_or(|end| end > source.size) {
                return Err(Error::Memory);
            }
            total = total.checked_add(size).ok_or(Error::Memory)?;
        }
        if total != geometry.size {
            return Err(Error::Memory);
        }
        geometry.require_initialized(true)?;
        let mut copies = Vec::new();
        let mut groups = Vec::with_capacity(parts.len());
        let mut at = 0;
        for &(buffer, offset, size) in parts {
            let first = copies.len();
            if !append(&mut copies, region, &geometry, at, offset, size)? {
                return Ok(None);
            }
            let source = self.copy_read_buffer(buffer).ok_or(Error::Missing)?;
            groups.push((source.buffer, first..copies.len()));
            at += size;
        }
        // Every byte is covered exactly once in original stream order. Admit the
        // image write once: separate calls would create false whole-image WAWs.
        let command = self.begin_graphics()?;
        self.note_buffer_ranges(parts.iter().copied())?;
        let mut accesses = Vec::with_capacity(parts.len() + 1);
        accesses.push(self.texture_access(image, vk::PipelineStageFlags2::COPY, true));
        accesses.extend(parts.iter().map(|&(buffer, offset, size)| {
            self.buffer_range_access(buffer, offset, size, vk::PipelineStageFlags2::COPY, false)
        }));
        self.order_accesses(command, accesses);
        for (source, selected) in groups {
            unsafe {
                self.logical.device.cmd_copy_buffer_to_image(
                    command,
                    source,
                    geometry.handle,
                    vk::ImageLayout::GENERAL,
                    &copies[selected],
                );
            }
        }
        // Complete original-region coverage, not a fragment, proves initialization.
        self.finish_texture_transfer(image, region, geometry.full, true)?;
        Ok(Some(copies.len()))
    }
}

fn append(
    copies: &mut Vec<vk::BufferImageCopy>,
    original: vk::BufferImageCopy,
    geometry: &Geometry,
    start: u64,
    source: u64,
    size: u64,
) -> Result<bool, Error> {
    let bytes = u64::from(geometry.block.2);
    if start % bytes != 0 || size % bytes != 0 {
        return Ok(false);
    }
    let mut consumed = 0;
    while consumed < size {
        let at = start + consumed;
        let slice = at / geometry.image_pitch;
        let row = (at % geometry.image_pitch) / geometry.row_bytes;
        let x = at % geometry.row_bytes;
        let remaining = size - consumed;
        let full_rows = if x == 0 {
            remaining / geometry.row_bytes
        } else {
            0
        };
        let (width, height, count) = if full_rows != 0 {
            let height = full_rows.min(geometry.rows - row);
            (
                u64::from(original.image_extent.width),
                height,
                height * geometry.row_bytes,
            )
        } else {
            let count = remaining.min(geometry.row_bytes - x);
            (count / bytes, 1, count)
        };
        let offset = source.checked_add(consumed).ok_or(Error::Memory)?;
        if offset % bytes.max(4) != 0 {
            return Ok(false);
        }
        let mut region = original;
        region.buffer_offset = offset;
        region.image_offset.x =
            i32::try_from(original.image_offset.x as u64 + x / bytes).map_err(|_| Error::Memory)?;
        region.image_offset.y =
            i32::try_from(original.image_offset.y as u64 + row).map_err(|_| Error::Memory)?;
        region.image_extent = vk::Extent3D {
            width: u32::try_from(width).map_err(|_| Error::Memory)?,
            height: u32::try_from(height).map_err(|_| Error::Memory)?,
            depth: 1,
        };
        region.image_subresource.layer_count = 1;
        if geometry.volume {
            region.image_offset.z =
                i32::try_from(original.image_offset.z as u64 + slice).map_err(|_| Error::Memory)?;
        } else {
            region.image_subresource.base_array_layer =
                u32::try_from(u64::from(original.image_subresource.base_array_layer) + slice)
                    .map_err(|_| Error::Memory)?;
        }
        copies.push(region);
        consumed += count;
    }
    Ok(true)
}
