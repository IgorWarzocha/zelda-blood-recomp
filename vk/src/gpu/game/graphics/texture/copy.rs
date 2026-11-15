//! Queue-ordered image copies without a canonical CPU roundtrip.
use super::super::upload::aspect_block;
use super::{GameRenderer, Texture};
use crate::Error;
use ash::vk;

impl GameRenderer {
    /// Bit-preserving copies, not format conversion or guest layout changes.
    /// A full destination subresource needs no prior canonical initialization.
    /// Both owners remain in the ordinary recorder/resource-retirement domain.
    /// Unsupported returns before recording, allowing a canonical CPU fallback.
    pub fn copy_texture_image(
        &mut self,
        source: u64,
        destination: u64,
        region: vk::ImageCopy,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let src = self.graphics.images.get(&source).ok_or(Error::Missing)?;
        let dst = self
            .graphics
            .images
            .get(&destination)
            .ok_or(Error::Missing)?;
        if source == destination
            || src.samples != dst.samples
            || src.kind != dst.kind
            || region.src_subresource.aspect_mask != src.aspect
            || region.dst_subresource.aspect_mask != dst.aspect
            || src.aspect != dst.aspect
            || region.src_subresource.layer_count != region.dst_subresource.layer_count
            || !src.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || !dst.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Unsupported);
        }
        // Copy compatibility is broader than image-view compatibility. Keep
        // identical block extents so region coordinates need no size adjustment.
        if src.format != dst.format
            && (src.aspect != vk::ImageAspectFlags::COLOR
                || src.samples != vk::SampleCountFlags::TYPE_1
                || aspect_block(src.format, src.aspect)? != aspect_block(dst.format, dst.aspect)?)
        {
            return Err(Error::Unsupported);
        }
        let mut copies = Vec::new();
        let mut full_destination = false;
        // Vulkan requires separate regions for combined depth/stencil storage.
        for aspect in [
            vk::ImageAspectFlags::COLOR,
            vk::ImageAspectFlags::DEPTH,
            vk::ImageAspectFlags::STENCIL,
        ] {
            if !src.aspect.contains(aspect) {
                continue;
            }
            let src_sub = vk::ImageSubresourceLayers {
                aspect_mask: aspect,
                ..region.src_subresource
            };
            let dst_sub = vk::ImageSubresourceLayers {
                aspect_mask: aspect,
                ..region.dst_subresource
            };
            validate(src, src_sub, region.src_offset, region.extent, true)?;
            full_destination = validate(dst, dst_sub, region.dst_offset, region.extent, false)?;
            copies.push(vk::ImageCopy {
                src_subresource: src_sub,
                dst_subresource: dst_sub,
                ..region
            });
        }
        let accesses = vec![
            self.texture_access(source, vk::PipelineStageFlags2::COPY, false),
            self.texture_access(destination, vk::PipelineStageFlags2::COPY, true),
        ];
        let destination_id = destination;
        let (source, destination) = (src.handle, dst.handle);
        let command = self.transfer_recording_command()?;
        self.order_accesses(command, accesses);
        unsafe {
            self.logical.device.cmd_copy_image(
                command,
                source,
                vk::ImageLayout::GENERAL,
                destination,
                vk::ImageLayout::GENERAL,
                &copies,
            );
        }
        self.finish_graphics()?;
        self.note_texture_write(destination_id)?;
        if full_destination {
            let dst = self
                .graphics
                .images
                .get_mut(&destination_id)
                .ok_or(Error::Missing)?;
            let sub = region.dst_subresource;
            for layer in sub.base_array_layer..sub.base_array_layer + sub.layer_count {
                dst.initialized[(layer * dst.levels + sub.mip_level) as usize] |= sub.aspect_mask;
            }
        }
        Ok(())
    }
}

fn validate(
    image: &Texture,
    sub: vk::ImageSubresourceLayers,
    offset: vk::Offset3D,
    extent: vk::Extent3D,
    source: bool,
) -> Result<bool, Error> {
    if sub.mip_level >= image.levels
        || sub.layer_count == 0
        || sub
            .base_array_layer
            .checked_add(sub.layer_count)
            .is_none_or(|end| end > image.layers)
    {
        return Err(Error::Memory);
    }
    let mip = vk::Extent3D {
        width: (image.extent.width >> sub.mip_level).max(1),
        height: (image.extent.height >> sub.mip_level).max(1),
        depth: (image.extent.depth >> sub.mip_level).max(1),
    };
    let (bw, bh, _) = aspect_block(image.format, sub.aspect_mask)?;
    if offset.x < 0
        || offset.y < 0
        || offset.z < 0
        || extent.width == 0
        || extent.height == 0
        || extent.depth == 0
        || (offset.x as u32)
            .checked_add(extent.width)
            .is_none_or(|end| end > mip.width)
        || (offset.y as u32)
            .checked_add(extent.height)
            .is_none_or(|end| end > mip.height)
        || (offset.z as u32)
            .checked_add(extent.depth)
            .is_none_or(|end| end > mip.depth)
        || offset.x as u32 % bw != 0
        || offset.y as u32 % bh != 0
        || (extent.width % bw != 0 && offset.x as u32 + extent.width != mip.width)
        || (extent.height % bh != 0 && offset.y as u32 + extent.height != mip.height)
        || (image.kind == vk::ImageType::TYPE_3D
            && (sub.base_array_layer != 0 || sub.layer_count != 1))
        || (image.kind != vk::ImageType::TYPE_3D && (offset.z != 0 || extent.depth != 1))
    {
        return Err(Error::Memory);
    }
    let full = offset == vk::Offset3D::default() && extent == mip;
    // Source bytes must exist. Only full writes establish new destination
    // contents; partial writes must preserve every untouched texel.
    if (source || !full)
        && (sub.base_array_layer..sub.base_array_layer + sub.layer_count).any(|layer| {
            !image.initialized[(layer * image.levels + sub.mip_level) as usize]
                .contains(sub.aspect_mask)
        })
    {
        return Err(Error::Phase);
    }
    Ok(full)
}
