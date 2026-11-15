use super::{super::GameRenderer, TextureUpload};
use crate::Error;
use ash::vk;

/// Storage geometry, not channel interpretation. Unknown formats are errors.
pub(super) fn block(format: vk::Format) -> Result<(u32, u32, u32), Error> {
    use vk::Format as F;
    Ok(match format {
        F::R8_UNORM | F::R8_SNORM | F::R8_UINT | F::R8_SINT | F::S8_UINT => (1, 1, 1),
        F::R8G8_UNORM
        | F::R8G8_SNORM
        | F::R8G8_UINT
        | F::R8G8_SINT
        | F::R16_UNORM
        | F::R16_SNORM
        | F::R16_UINT
        | F::R16_SINT
        | F::R16_SFLOAT
        | F::R5G6B5_UNORM_PACK16
        | F::B5G6R5_UNORM_PACK16
        | F::R5G5B5A1_UNORM_PACK16
        | F::A1R5G5B5_UNORM_PACK16
        | F::R4G4B4A4_UNORM_PACK16
        | F::D16_UNORM => (1, 1, 2),
        F::R8G8B8A8_UNORM
        | F::R8G8B8A8_SRGB
        | F::R8G8B8A8_SNORM
        | F::R8G8B8A8_UINT
        | F::R8G8B8A8_SINT
        | F::B8G8R8A8_UNORM
        | F::B8G8R8A8_SRGB
        | F::A2B10G10R10_UNORM_PACK32
        | F::A2B10G10R10_UINT_PACK32
        | F::B10G11R11_UFLOAT_PACK32
        | F::E5B9G9R9_UFLOAT_PACK32
        | F::R32_SFLOAT
        | F::R32_UINT
        | F::R32_SINT
        | F::R16G16_UNORM
        | F::R16G16_SNORM
        | F::R16G16_UINT
        | F::R16G16_SINT
        | F::R16G16_SFLOAT
        | F::D32_SFLOAT
        | F::X8_D24_UNORM_PACK32 => (1, 1, 4),
        F::R32G32_SFLOAT
        | F::R32G32_UINT
        | F::R32G32_SINT
        | F::R16G16B16A16_UNORM
        | F::R16G16B16A16_SNORM
        | F::R16G16B16A16_SFLOAT
        | F::R16G16B16A16_UINT
        | F::R16G16B16A16_SINT => (1, 1, 8),
        F::R32G32B32A32_SFLOAT | F::R32G32B32A32_UINT | F::R32G32B32A32_SINT => (1, 1, 16),
        F::BC1_RGBA_UNORM_BLOCK
        | F::BC1_RGBA_SRGB_BLOCK
        | F::BC1_RGB_UNORM_BLOCK
        | F::BC1_RGB_SRGB_BLOCK
        | F::BC4_UNORM_BLOCK
        | F::BC4_SNORM_BLOCK => (4, 4, 8),
        F::BC2_UNORM_BLOCK
        | F::BC2_SRGB_BLOCK
        | F::BC3_UNORM_BLOCK
        | F::BC3_SRGB_BLOCK
        | F::BC5_UNORM_BLOCK
        | F::BC5_SNORM_BLOCK
        | F::BC6H_UFLOAT_BLOCK
        | F::BC6H_SFLOAT_BLOCK
        | F::BC7_UNORM_BLOCK
        | F::BC7_SRGB_BLOCK => (4, 4, 16),
        F::ASTC_4X4_UNORM_BLOCK | F::ASTC_4X4_SRGB_BLOCK => (4, 4, 16),
        F::ASTC_5X4_UNORM_BLOCK | F::ASTC_5X4_SRGB_BLOCK => (5, 4, 16),
        F::ASTC_5X5_UNORM_BLOCK | F::ASTC_5X5_SRGB_BLOCK => (5, 5, 16),
        F::ASTC_6X5_UNORM_BLOCK | F::ASTC_6X5_SRGB_BLOCK => (6, 5, 16),
        F::ASTC_6X6_UNORM_BLOCK | F::ASTC_6X6_SRGB_BLOCK => (6, 6, 16),
        F::ASTC_8X5_UNORM_BLOCK | F::ASTC_8X5_SRGB_BLOCK => (8, 5, 16),
        F::ASTC_8X6_UNORM_BLOCK | F::ASTC_8X6_SRGB_BLOCK => (8, 6, 16),
        F::ASTC_8X8_UNORM_BLOCK | F::ASTC_8X8_SRGB_BLOCK => (8, 8, 16),
        F::ASTC_10X5_UNORM_BLOCK | F::ASTC_10X5_SRGB_BLOCK => (10, 5, 16),
        F::ASTC_10X6_UNORM_BLOCK | F::ASTC_10X6_SRGB_BLOCK => (10, 6, 16),
        F::ASTC_10X8_UNORM_BLOCK | F::ASTC_10X8_SRGB_BLOCK => (10, 8, 16),
        F::ASTC_10X10_UNORM_BLOCK | F::ASTC_10X10_SRGB_BLOCK => (10, 10, 16),
        F::ASTC_12X10_UNORM_BLOCK | F::ASTC_12X10_SRGB_BLOCK => (12, 10, 16),
        F::ASTC_12X12_UNORM_BLOCK | F::ASTC_12X12_SRGB_BLOCK => (12, 12, 16),
        _ => return Err(Error::Unsupported),
    })
}

impl GameRenderer {
    pub fn upload_texture(&mut self, id: u64, uploads: &[TextureUpload<'_>]) -> Result<(), Error> {
        let aspect = self.graphics.images.get(&id).ok_or(Error::Missing)?.aspect;
        self.upload_texture_aspect(id, aspect, uploads)
    }

    pub fn upload_texture_aspect(
        &mut self,
        id: u64,
        aspect: vk::ImageAspectFlags,
        uploads: &[TextureUpload<'_>],
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        if image.samples != vk::SampleCountFlags::TYPE_1
            || aspect.as_raw().count_ones() != 1
            || !image.aspect.contains(aspect)
        {
            return Err(Error::Unsupported);
        }
        let (bw, bh, bytes) = aspect_block(image.format, aspect)?;
        let mut data = Vec::new();
        let mut regions = Vec::new();
        let mut full = Vec::new();
        for upload in uploads {
            if upload.level >= image.levels || upload.layer >= image.layers {
                return Err(Error::Memory);
            }
            let mip = vk::Extent3D {
                width: (image.extent.width >> upload.level).max(1),
                height: (image.extent.height >> upload.level).max(1),
                depth: (image.extent.depth >> upload.level).max(1),
            };
            let e = upload.extent;
            let o = upload.offset;
            if o.x < 0
                || o.y < 0
                || o.z < 0
                || e.width == 0
                || e.height == 0
                || e.depth == 0
                || (o.x as u32)
                    .checked_add(e.width)
                    .is_none_or(|v| v > mip.width)
                || (o.y as u32)
                    .checked_add(e.height)
                    .is_none_or(|v| v > mip.height)
                || (o.z as u32)
                    .checked_add(e.depth)
                    .is_none_or(|v| v > mip.depth)
                || o.x as u32 % bw != 0
                || o.y as u32 % bh != 0
                || (e.width % bw != 0 && o.x as u32 + e.width != mip.width)
                || (e.height % bh != 0 && o.y as u32 + e.height != mip.height)
            {
                return Err(Error::Memory);
            }
            let expected = u64::from(e.width.div_ceil(bw))
                .checked_mul(u64::from(e.height.div_ceil(bh)))
                .and_then(|v| v.checked_mul(u64::from(e.depth)))
                .and_then(|v| v.checked_mul(u64::from(bytes)))
                .ok_or(Error::Memory)?;
            if upload.bytes.len() as u64 != expected {
                return Err(Error::Memory);
            }
            // Vulkan buffer offsets must be multiples of both four and block size.
            let alignment = bytes.max(4) as usize;
            let offset =
                data.len().checked_add(alignment - 1).ok_or(Error::Memory)? / alignment * alignment;
            data.resize(offset, 0);
            data.extend_from_slice(upload.bytes);
            regions.push(
                vk::BufferImageCopy::default()
                    .buffer_offset(offset as u64)
                    .image_offset(o)
                    .image_extent(e)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(aspect)
                            .mip_level(upload.level)
                            .base_array_layer(upload.layer)
                            .layer_count(1),
                    ),
            );
            if o == vk::Offset3D::default() && e == mip {
                full.push((upload.layer * image.levels + upload.level) as usize);
            }
        }
        if data.is_empty() {
            return Ok(());
        }
        let (staging, source_offset) = self.stage_upload(&data)?;
        for region in &mut regions {
            region.buffer_offset = region
                .buffer_offset
                .checked_add(source_offset)
                .ok_or(Error::Memory)?;
        }
        let result = (|| {
            let command = self.transfer_recording_command()?;
            self.order_accesses(
                command,
                vec![self.texture_access(id, vk::PipelineStageFlags2::COPY, true)],
            );
            let image = &self.graphics.images[&id];
            unsafe {
                self.logical.device.cmd_copy_buffer_to_image(
                    command,
                    staging,
                    image.handle,
                    vk::ImageLayout::GENERAL,
                    &regions,
                )
            };
            self.finish_graphics()
        })();
        result?;
        self.note_texture_write(id)?;
        for index in full {
            self.graphics
                .images
                .get_mut(&id)
                .ok_or(Error::Missing)?
                .initialized[index] |= aspect;
        }
        Ok(())
    }
}

pub(super) fn aspect_block(
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
) -> Result<(u32, u32, u32), Error> {
    if aspect == vk::ImageAspectFlags::STENCIL {
        return Ok((1, 1, 1));
    }
    if aspect == vk::ImageAspectFlags::DEPTH {
        return Ok((
            1,
            1,
            match format {
                vk::Format::D16_UNORM | vk::Format::D16_UNORM_S8_UINT => 2,
                vk::Format::X8_D24_UNORM_PACK32
                | vk::Format::D24_UNORM_S8_UINT
                | vk::Format::D32_SFLOAT
                | vk::Format::D32_SFLOAT_S8_UINT => 4,
                _ => return Err(Error::Unsupported),
            },
        ));
    }
    block(format)
}
