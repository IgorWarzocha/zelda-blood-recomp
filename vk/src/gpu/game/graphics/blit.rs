//! Filtered/mirrored copies between actual guest image subresources.
use super::super::GameRenderer;
use crate::Error;
use ash::vk;

impl GameRenderer {
    pub fn blit_texture(
        &mut self,
        source: u64,
        destination: u64,
        source_offsets: [vk::Offset3D; 2],
        destination_offsets: [vk::Offset3D; 2],
        linear: bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let src = self.graphics.views.get(&source).ok_or(Error::Missing)?;
        let dst = self
            .graphics
            .views
            .get(&destination)
            .ok_or(Error::Missing)?;
        let si = self.graphics.images.get(&src.image).ok_or(Error::Missing)?;
        let di = self.graphics.images.get(&dst.image).ok_or(Error::Missing)?;
        if src.image == dst.image
            || si.samples != vk::SampleCountFlags::TYPE_1
            || di.samples != vk::SampleCountFlags::TYPE_1
            // ImageBlit array layers cannot encode an attachment Z slice.
            || src.depth_slice || dst.depth_slice
            || src.levels != 1
            || dst.levels != 1
            || src.layers != dst.layers
            || src.aspect != dst.aspect
            || si.kind != di.kind
            || src.format != si.format
            || dst.format != di.format
            || !si.initialized(src)
            || (linear && src.aspect != vk::ImageAspectFlags::COLOR)
        {
            return Err(Error::Unsupported);
        }
        validate_offsets(source_offsets, si.extent, src.base_level, si.kind)?;
        validate_offsets(destination_offsets, di.extent, dst.base_level, di.kind)?;
        let src_features = unsafe {
            self.loaded
                .instance()
                .get_physical_device_format_properties(self.adapter.physical, si.format)
        }
        .optimal_tiling_features;
        let dst_features = unsafe {
            self.loaded
                .instance()
                .get_physical_device_format_properties(self.adapter.physical, di.format)
        }
        .optimal_tiling_features;
        if !src_features.contains(vk::FormatFeatureFlags::BLIT_SRC)
            || !dst_features.contains(vk::FormatFeatureFlags::BLIT_DST)
            || (linear
                && !src_features.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR))
            || integer_class(si.format) != integer_class(di.format)
            || (src.aspect != vk::ImageAspectFlags::COLOR && si.format != di.format)
        {
            return Err(Error::Unsupported);
        }
        let image_id = dst.image;
        let source_id = src.image;
        let mut copies = Vec::new();
        for aspect in [
            vk::ImageAspectFlags::COLOR,
            vk::ImageAspectFlags::DEPTH,
            vk::ImageAspectFlags::STENCIL,
        ] {
            if !src.aspect.contains(aspect) {
                continue;
            }
            copies.push(
                vk::ImageBlit::default()
                    .src_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: aspect,
                        mip_level: src.base_level,
                        base_array_layer: src.base_layer,
                        layer_count: src.layers,
                    })
                    .dst_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: aspect,
                        mip_level: dst.base_level,
                        base_array_layer: dst.base_layer,
                        layer_count: dst.layers,
                    })
                    .src_offsets(source_offsets)
                    .dst_offsets(destination_offsets),
            );
        }
        let (source, destination) = (si.handle, di.handle);
        let (layer, layers, level, aspect) =
            (dst.base_layer, dst.layers, dst.base_level, dst.aspect);
        let command = self.begin_graphics()?;
        self.order_accesses(
            command,
            vec![
                self.texture_access(source_id, vk::PipelineStageFlags2::BLIT, false),
                self.texture_access(image_id, vk::PipelineStageFlags2::BLIT, true),
            ],
        );
        unsafe {
            self.logical.device.cmd_blit_image(
                command,
                source,
                vk::ImageLayout::GENERAL,
                destination,
                vk::ImageLayout::GENERAL,
                &copies,
                if linear {
                    vk::Filter::LINEAR
                } else {
                    vk::Filter::NEAREST
                },
            );
        }
        self.finish_graphics()?;
        self.note_texture_write(image_id)?;
        let image = self
            .graphics
            .images
            .get_mut(&image_id)
            .ok_or(Error::Missing)?;
        for layer in layer..layer + layers {
            image.initialized[(layer * image.levels + level) as usize] |= aspect;
        }
        Ok(())
    }
}

fn validate_offsets(
    offsets: [vk::Offset3D; 2],
    extent: vk::Extent3D,
    level: u32,
    kind: vk::ImageType,
) -> Result<(), Error> {
    for point in offsets {
        if point.x < 0
            || point.y < 0
            || point.z < 0
            || point.x as u32 > (extent.width >> level).max(1)
            || point.y as u32 > (extent.height >> level).max(1)
            || point.z as u32 > (extent.depth >> level).max(1)
        {
            return Err(Error::Memory);
        }
    }
    if offsets[0].x == offsets[1].x
        || offsets[0].y == offsets[1].y
        || offsets[0].z == offsets[1].z
        || (kind != vk::ImageType::TYPE_3D && (offsets[0].z != 0 || offsets[1].z != 1))
    {
        return Err(Error::Unsupported);
    }
    Ok(())
}

pub(super) fn integer_class(format: vk::Format) -> u8 {
    use vk::Format as F;
    match format {
        F::R8_UINT
        | F::R8G8_UINT
        | F::R8G8B8_UINT
        | F::R8G8B8A8_UINT
        | F::B8G8R8_UINT
        | F::B8G8R8A8_UINT
        | F::R16_UINT
        | F::R16G16_UINT
        | F::R16G16B16_UINT
        | F::R16G16B16A16_UINT
        | F::R32_UINT
        | F::R32G32_UINT
        | F::R32G32B32_UINT
        | F::R32G32B32A32_UINT
        | F::A2B10G10R10_UINT_PACK32
        | F::A2R10G10B10_UINT_PACK32
        | F::A8B8G8R8_UINT_PACK32 => 1,
        F::R8_SINT
        | F::R8G8_SINT
        | F::R8G8B8_SINT
        | F::R8G8B8A8_SINT
        | F::B8G8R8_SINT
        | F::B8G8R8A8_SINT
        | F::R16_SINT
        | F::R16G16_SINT
        | F::R16G16B16_SINT
        | F::R16G16B16A16_SINT
        | F::R32_SINT
        | F::R32G32_SINT
        | F::R32G32B32_SINT
        | F::R32G32B32A32_SINT
        | F::A2B10G10R10_SINT_PACK32
        | F::A2R10G10B10_SINT_PACK32
        | F::A8B8G8R8_SINT_PACK32 => 2,
        _ => 0,
    }
}
